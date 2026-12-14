# Production readiness

Version: 0.2.0
Date: 2026-12-13
Scope: `techverse-agent/` (Rust workspace + Tauri desktop shell)

This is the deliverable index for the upgrade. Claims link to a check that was
actually run on this tree.

## 1. Architecture and migration

- [UPGRADE_AUDIT.md](UPGRADE_AUDIT.md) — baseline architecture, confirmed
  defects, security/performance assessment, changes, migration risks.
- [RESEARCH_AND_DESIGN.md](RESEARCH_AND_DESIGN.md) — upstream patterns and the
  decisions taken, with trade-offs.
- [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) — phase status and remaining
  work.
- [architecture.md](architecture.md) — runtime lifecycle, storage, security
  boundaries, desktop contract.

## 2. Existing versus improved inventory

| Capability | v0.1.0 | v0.2.0 |
|---|---|---|
| Agent loop | bounded iteration/tool/token loop | validated lifecycle state machine, deadlines, cancellation, checkpoints |
| Plans | prose only | durable plans/tasks in SQLite; completion guard |
| Resume | session messages at run end | session status recovery, checkpoints, `tv restore`, `tv resume` |
| Editing | whole-file write | atomic writes, sha anchors, hashline, `edit_lines`, `apply_patch` |
| Tools | 14 | 50+ incl. glob/find/file-info/multi-read, git branch/commit/worktree, LSP (incl. workspace diagnostics/format apply), delegation, plan/memory, MCP resources/prompts |
| Tool args | descriptive schema | validated before execution |
| Providers | OpenAI-compatible/Anthropic/Ollama | + reasoning/embeddings/parallel-cache capability flags, fallbacks on failure |
| Routing | task-kind scoring | + logical roles (`[roles]`), role-aware selection |
| Context | drop oldest | pressure-triggered compaction, `/compact`, configurable tool-result cap |
| Subagents | none | read-only sharing or Git-worktree isolation, patch return, budgeted |
| LSP | none | diagnostics/definition/references/hover/symbols/rename/actions/format |
| Hooks | none | lifecycle hooks with filtered env, timeout, warn/block/ignore |
| Memory | FTS + optional embeddings | + session search, plan solutions, `remember`, usage metrics |
| API | status/models/runs/run | + plans, checkpoints, metrics, tools, sessions, diff, delegation, approvals, changes/undo, replay, skills, memory, MCP, rate limit |
| TUI | single column | sidebar + conversation + inspector + status bar; responsive tests |
| Desktop | none | Tauri 2 + React shell: approvals, replay, changes/undo, catalog, NSIS installer |
| Tests | 61 | 126 passing (+1 live LSP test ignored by default) |

## 3. Structure

```
crates/tv-core        models (lifecycle, plans, roles), config, routing, policy, token, events
crates/tv-providers   OpenAI/Anthropic/Ollama transports, registry/discovery, catalog
crates/tv-memory      SQLite schema v2, plans/tasks/checkpoints, FTS, ANN, metrics
crates/tv-runtime     agent, patch, validate, tools, hooks, lsp, subagents, mcp, sandbox, skills
crates/tv-server      loopback Axum API, auth, CORS, rate limit
crates/tv-cli         CLI, chat commands, Ratatui TUI
desktop/              Tauri 2 + React + TypeScript client
```

## 4. Feature documentation

- Lifecycle: [architecture.md](architecture.md#run-state-machine).
- Provider/model roles: [providers.md](providers.md), `[roles]` in the config.
- Multi-agent: `delegate_agent` in the tool docs and API `POST /v1/agents/delegate`.
- Tools/MCP: README `Tools and safety`, [agent-protocol.md](agent-protocol.md).
- Undo journal and approvals: README `Undo and approval`, desktop README.
- Plugins: [plugins.md](plugins.md).
- Benchmarks: [evaluation.md](evaluation.md).
- Skills/hooks: README `Skills`, `.tv.toml.example` hook section.
- Memory/context: [architecture.md](architecture.md#context-and-token-budget).
- Security/sandbox: [security.md](security.md), [UPGRADE_AUDIT.md](UPGRADE_AUDIT.md#4-security-assessment).
- CLI: [cli-reference.md](cli-reference.md).
- Desktop: [../desktop/README.md](../desktop/README.md).

## 5. Verification (run after the last edit)

```text
cargo fmt --all -- --check                                  PASS
cargo clippy --workspace --all-targets --all-features -D warnings   PASS
cargo test --workspace                                      PASS (126 passed, 1 ignored)
cargo build --workspace --release                           PASS
desktop: npm run build                                      PASS
desktop: cargo check (src-tauri)                            PASS
desktop: npx tauri build                                    PASS (exe + NSIS installer)
desktop: tauri signer sign (local key)                      PASS (.sig emitted)
windows AppContainer: live whoami + outside-write denial     PASS
windows AppContainer integration test (tv binary)            PASS
```

Live desktop verification: `tv serve` + mock OpenAI-compatible model, UI in
Chromium at 1440×900. The run paused at an approval dialog, the approved
`write_file` landed in the selected workspace, the Changes screen listed the
journal entry, undo removed the file, and the Replay timeline showed all 15
events. Screenshots:

- [TUI at 120×40](assets/tui-120x40.png) (rendered from the Ratatui test backend)
- [Approval dialog during a live run](assets/desktop-approval.png)
- [Workspace after an approved streaming run](assets/desktop-workspace.png)
- [Recorded changes and undo](assets/desktop-changes.png)
- [Replay timeline](assets/desktop-replay.png)
- [Plan & tasks](assets/desktop-plan.png)
- [Usage metrics](assets/desktop-usage.png)

Live LSP verification was not possible on this machine: `rust-analyzer` is a
rustup proxy whose component is not installed, and the LSP client correctly
reports it as unavailable instead of advertising a working server. LSP
protocol framing and a hostile fake server are tested; the live rust-analyzer
test is `#[ignore]` and skips when no probed server exists.

## 6. Benchmarks

Recorded real-model run (2026-12-14): `ollama/qwen2.5-coder:7b` passed **6/6**
isolated benchmark cases in ~46 s, 32,047 input / 1,708 output tokens, 0 false
completions. Full evidence: `docs/benchmarks/2026-12-14-qwen2.5-coder-7b.json`.
A 12B local model run was attempted but exceeded a 20-minute wall clock on this
CPU-only host and was terminated; no result is claimed for it.

No new micro-benchmark was added; existing measurements remain invalidated only
by code paths that were not on the measured hot path. Baseline context
assembly was 351 µs release (10k messages, 32k budget) and CLI startup
10.8–14.0 ms. The new per-run overhead is one plan upsert, one checkpoint every
2 iterations, and a sqlite metrics row per run. LSP adds one process start per
query (cold start, reported as unavailable when no server exists).

Token/cost figures are recorded per run in `run_metrics`; the desktop Usage
screen and `GET /v1/metrics` expose them. No aggregate model-quality benchmark
is claimed.

## 7. Known limitations

- The process/Job Object backend is not a container and does not enforce
  network isolation. `security.require_network_isolation = true` fails closed
  unless bubblewrap, Docker or the Windows AppContainer backend is active.
  Windows AppContainer (`sandbox = "app-container"`) provides a filesystem
  boundary and no network capabilities without admin; it needs a supported
  Windows build and explicit extra read roots for toolchains. Hooks remain
  trusted local commands outside the sandbox.
- LSP is cold-start per query. File diagnostics, workspace pull diagnostics,
  rename/edit retrieval, formatting (optional apply), and opt-in format-on-write
  exist; no incremental document cache or automatic rename application.
- Plans require model cooperation; the harness warns when a complex run never
  plans, and refuses `completed` when a plan exists with pending tasks.
- Subagent patches are returned, not auto-applied.
- Plugins are manifest files over MCP with install/update/remove and optional
  Ed25519 signature verification; isolation is the MCP child process. There is
  no plugin marketplace.
- Desktop has approval dialogs, a replay timeline, changes/undo and an NSIS
  installer signed with a local updater key. It is not Authenticode-signed with
  a trusted certificate and has no auto-update endpoint.
- Checkpoints restore transcript/plan; file undo is separate, covers file tools
  only, and refuses files changed after the run.
- Six benchmark fixtures and a model-dependent suite exist. No credentialed
  model comparison is recorded; deterministic unit/integration coverage is.

## 8. Install and upgrade

Build:

```bash
cargo build --workspace --release
# binary: target/release/tv
```

Desktop:

```bash
cd desktop
npm install
npm run tauri dev     # or npm run tauri build
```

Upgrade from 0.1.0:

- Existing configs load; unknown values are rejected at validation time.
- The database upgrades to schema v2 on first open and writes
  `<db>.bak-v1` before the migration.
- Old run reports deserialize (new fields default).
- `write_file` is stricter: existing files need `expected_sha256` or
  `overwrite=true`.
- Run `tv doctor` after upgrading; it reports schema version, roles, hooks,
  plans and LSP availability.

## 9. Readiness assessment

Production-ready for local, single-user engineering work through CLI, chat, TUI,
API and desktop, with explicit security boundaries. The agent is measurably more
reliable: stale edits are rejected, plans/checkpoints survive restarts, tool
arguments are validated, subagents cannot share writes, and completion is tied
to plan state and verification.

Production-grade for single-user engineering on Windows with AppContainer,
Linux with bubblewrap, or Docker. Not yet production-grade for: untrusted
plugins (MCP child-process isolation only), trusted Authenticode/notarized
installers (a local updater key signs the artifact), and credentialed model
benchmarks. Those require trust/credentials or distribution infrastructure, not
missing harness code.
