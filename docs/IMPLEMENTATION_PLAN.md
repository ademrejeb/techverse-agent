# Implementation plan and status

Living plan for the v0.1.0 → production harness upgrade. Status is evidence
based; a phase is only `done` when its checks pass on this tree.

## Phase 1 — Audit and stabilize — done

- Full crate/tool/loop/TUI/API/storage audit: `docs/UPGRADE_AUDIT.md`.
- Baseline `cargo test --workspace` (61 tests) recorded.
- Audit found and this upgrade fixed the tool-allowlist bypass, duplicate-call
  accounting, blind overwrites and missing recovery state.

## Phase 2 — Core harness — done

- `AgentState`/`StateMachine` with validated transitions and persisted history.
- Durable `Plan`, `PlanTask`, `Checkpoint`; schema v2 with backup and
  `PRAGMA user_version`.
- Plan tools; completion guard; checkpoints; interrupted-session recovery.
- Context pressure compaction, manual `/compact`, role routing, fallback
  models, cancellation, deadline, retries, profiles' tool budgets.
- Verification discovery when required (`Cargo.toml`, package scripts,
  pyproject/pytest, go.mod).

## Phase 3 — Coding toolchain — done (workspace diagnostics partial)

- Atomic writes with read-after-write hash verification.
- Hashline reads, anchored string edits, line-anchored edits, unified patches.
- glob/find/file_info/multi-read; move/delete.
- Git log/show/branch/checkout/stage/unstage/commit/worktree.
- LSP: diagnostics, definition, references, hover, document symbols, rename,
  code actions, formatting; explicit fallback.
- Workspace pull diagnostics (`lsp_workspace_diagnostics`), formatting apply
  (`lsp_format apply=true`) and opt-in format-on-write are implemented.
- Remaining: incremental document cache and automatic rename/edit application.

## Phase 4 — Multi-agent runtime — done (core)

- Real subagent runs per role, own profile/model/tool budget.
- Read-only roles share the workspace; write roles use detached worktrees and
  return a unified patch; bounded parallel delegation; no recursion.
- The desktop shows plans/tasks and catalog data; patches still require review.
- Remaining: an agent manager that edits profiles/model roles in place.

## Phase 5 — Memory and context — done (core)

- FTS5 session search, usage metrics, plan/task/checkpoint persistence.
- `/compact` and automatic compaction under context pressure.
- `remember` tool for durable decisions/conventions; completed plans are
  captured as project solutions with provenance and confidence.
- Remaining: embedding generation on every captured memory (still optional and
  provider-dependent).

## Phase 6 — Extensibility — partial

- Done: skills, rules via profile instructions, lifecycle hooks, slash commands
  (CLI chat and TUI), MCP client.
- Hooks support session/prompt/plan/tool/file/verify/commit/error/approval/
  session-end events with filtered env, timeout and block policy.
- Done: manifests, discovery, duplicate/transport validation, explicit-config
  precedence, local/Git install, verified removal, Ed25519 detached signatures
  and `tv plugins list|install|remove|validate`. See [plugins.md](plugins.md).
- MCP resources/prompts are exposed as tools.
- Remaining: signed marketplace/distribution and isolation stronger than the
  MCP child process.
- Remaining: MCP resources/prompts surfaced as first-class tools.

## Phase 7 — Ecosystem — preserved

- Vaulta, TRICS, Replay and tech-debt adapters are unchanged and remain
  first-class tools.
- TRICS impact should be used before large refactors; the plan prompt now asks
  for it for complex work.
- Remaining: automatic TRICS index refresh before architecture changes.

## Phase 8 — Security — improved, partial

- Done: mandatory loopback token, origin-filtered CORS, read-only server mode,
  API rate limiting, tool allowlist enforcement, argument validation, atomic
  writes with anchors, hooks that cannot bypass approvals, redaction, API
  approval broker, strict network isolation (`require_network_isolation`),
  Docker strict mode on Windows.
- Remaining: AppContainer-grade isolation when Docker is absent; per-agent
  credentials; plugin isolation beyond MCP child processes.

## Phase 9 — TUI redesign — done (MVP)

- Sidebar (sessions, plan/tasks, agent), conversation, inspector (runtime,
  context bar, tools, warnings, keys), status bar (state, branch, plan, mode).
- Responsive at 120×40, 100×30, 80×24, 48×12 with render tests.
- Cooperative cancellation now reaches the runtime.
- Remaining: mouse support, inline syntax highlighting beyond fenced blocks,
  richer diff rendering in the conversation.

## Phase 10 — Desktop (Tauri 2) — done (MVP)

- Tauri 2 + React + TypeScript shell in `desktop/`; no second runtime and no
  business logic duplicated. It talks only to the loopback API.
- Screens: overview, workspace (streaming run, profile/mode/model, inspector,
  approval dialog), sessions/search/transcript, plans/tasks, working-tree diff,
  recorded changes/undo, replay timeline, usage metrics, tools, catalog
  (agents/skills/MCP/memory), connection settings.
- Security: only `core:default` Tauri capability, CSP restricted to loopback,
  no filesystem/shell/database command exposed to the webview.
- Verified live against `tv serve` + mock model: approval queue, approved write,
  recorded change, undo removing the file, replay timeline. Screenshots in
  `docs/assets/`.
- Packaging: NSIS installer built and updater-signed with a local key. No
  Authenticode/notarization certificate.
- Remaining: auto-update endpoint, trusted code-signing certificate, graph diff.

## Phase 11 — Evaluation — partial

- Done: deterministic tests for lifecycle, plans, checkpoints, patches, edits,
  validation, hooks, LSP framing/edits/fake server, approvals, undo journal,
  plugins/signatures, replay/API endpoints, TUI layouts, weak-model helpers.
- Six isolated multi-file benchmark fixtures and a model-dependent suite
  (`evals/bench-suite.json`) with success/tool/verification expectations.
- Remaining: run and record repeated comparisons on credentialed models.

## Phase 12 — Production release — partial

- Quality gates: `cargo fmt --check`, clippy `-D warnings`, workspace tests,
  release build.
- Remaining: signed cross-platform artifacts for the upgraded surface, desktop
  packaging, and a full security review of hooks/plugins.

## Acceptance scenarios

| Scenario | Status | Evidence |
|---|---|---|
| A. Build a feature | partial | plan → tools → verification loop and review profile exist; requires a configured model |
| B. Debug a 500 | partial | debugger profile, LSP/search tools, verification discovery; no production log source |
| C. Large refactor | partial | TRICS impact tool, delegation + worktrees, patch review; no automatic worktree merge |
| D. Security review | partial | security profile (read-only), TRICS Guard adapter, secret redaction; no bundled scanner |
| E. Resume interrupted work | done | session status recovery, checkpoints, `tv restore`, `tv resume` tests |
| F. Weak local model | done (harness) | compact prompts/tools, validation, anchored edits, plan state; no live 7B benchmark recorded |

## Verification commands

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Targeted checks used during the upgrade:

```bash
cargo test -p tv-runtime --test agent_e2e
cargo test -p tv-runtime --lib tools:: patch:: validate:: lsp::
cargo test -p tv-memory
cargo test -p tv-core
cargo test -p tv-cli --bin tv renders_supported
```
