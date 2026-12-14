# Research and design decisions

This document records the engineering patterns that shaped the upgrade. It is
not a feature comparison and no source code was copied. Each entry states the
problem, the pattern taken from upstream work, the TechVerse implementation,
trade-offs, and compatibility requirements.

Primary references were the current public documentation and repository
structure of Claude Code, OpenCode, Oh My Pi / Pi, OpenAI Codex CLI, Aider,
Goose, Cline, Continue, Gemini CLI and OpenHands, plus Ponytail, the Model
Context Protocol specification, the Agent Skills convention, LSP 3.17, the Agent
Client Protocol, SWE-bench and Terminal-Bench.

## 1. Explicit lifecycle state machine (Claude Code, Codex CLI)

- **Problem:** a prompt loop that tracks "running" by a boolean cannot
  distinguish planning, approval, tool waiting, verification or recovery. A
  crash leaves ambiguous state.
- **Pattern:** explicit agent phases with durable task state; the harness, not
  the model, owns transitions.
- **Implementation:** `AgentState` (`Idle`, `Understanding`, `Planning`,
  `AwaitingApproval`, `Executing`, `WaitingForTools`, `Delegating`,
  `Verifying`, `Recovering`, `Completed`, `Failed`, `Cancelled`) and
  `StateMachine` with `can_transition`. The runtime transitions before each
  phase, records `RunReport.states`, and persists the session as `running`
  until a terminal state is written.
- **Trade-offs:** more code than a status enum; invalid transitions surface as
  warnings instead of aborting a run.
- **Compatibility:** existing `RunEvent::State` strings remain; the typed state
  is additive.

## 2. Durable plan and task tools (Claude Code todo, OpenCode plan mode)

- **Problem:** multi-step work described only in prose cannot survive a restart
  or prove completion.
- **Pattern:** a small task list the model updates through tools; the harness
  refuses a "done" answer while required tasks are pending.
- **Implementation:** `Plan`/`PlanTask` models, SQLite tables and tools
  `update_plan`, `task_update`, `task_list`. A run with `auto_plan` and a
  complex task cannot finish `completed` with pending tasks.
- **Trade-offs:** models must cooperate; a missing plan is recorded as a
  warning rather than fabricated by the harness.
- **Compatibility:** plans are per session/workspace; old sessions have none.

## 3. Hash-anchored editing (Oh My Pi hashline, Aider edit formats)

- **Problem:** whole-string replacement fails on whitespace drift and silently
  applies stale edits after concurrent changes.
- **Pattern:** line anchors (hash per line) and content anchors; reject stale
  input and ask for a fresh read; prefer small anchored edits over whole-file
  rewrites.
- **Implementation:** `read_file` emits a file sha256 and optional
  `LINE:HASH | content`; `edit_file` accepts `expected_sha256`, tries exact then
  whitespace-tolerant matching, rejects ambiguity; `edit_lines` validates each
  expected line hash; `apply_patch` applies a validated unified diff.
- **Trade-offs:** hashes add output tokens; anchored edits require a prior read.
- **Compatibility:** `write_file` still exists but requires `expected_sha256`
  or `overwrite=true` on existing files.

## 4. All-or-nothing patch application (Codex CLI, Aider)

- **Problem:** a partially applied multi-file patch leaves an inconsistent tree.
- **Pattern:** parse and validate every target/context first, then write.
- **Implementation:** `patch::parse_unified_diff` + `apply_file_patch`;
  `apply_patch` resolves every path through `WorkspacePolicy` and computes all
  results before the first atomic write.
- **Trade-offs:** no partial recovery; context must match exactly (line
  endings are preserved).
- **Compatibility:** supports `git diff` output, `/dev/null` creation and
  deletion.

## 5. Tool schemas as executable contracts (OpenAI/Anthropic tool use)

- **Problem:** weak models emit missing, misspelled or mistyped arguments;
  failure halfway through an operation is worse than rejection.
- **Pattern:** validate arguments against the declared schema and return a
  precise repair message.
- **Implementation:** `validate::validate` covers the JSON-Schema subset used by
  built-in tools (type, required, additionalProperties, properties, arrays,
  enum, numeric bounds, string length). Invalid arguments never execute and are
  fed back to the model.
- **Trade-offs:** some valid but unusual schemas are not supported; tool
  authors must stay within the subset.
- **Compatibility:** existing schemas already fit; MCP tool schemas are
  validated by the same code.

## 6. Capability-aware model routing and roles (OpenCode, Continue)

- **Problem:** one model for every task either wastes money or under-powers
  planning/review.
- **Pattern:** a capability registry plus per-role routing; never assume every
  model has tools, structured output or a large context.
- **Implementation:** `ProviderCapabilities`/`ModelConfig` gained reasoning,
  embeddings, parallel tool calls and prompt-cache flags; `[roles]` maps
  default/planner/coder/reviewer/fast/explorer/debugger/summarizer/commit/
  vision/embedding to model keys; the router falls back to normal scoring.
  Provider failure tries alternate configured models with a recorded warning.
- **Trade-offs:** more configuration; unknown role keys fail validation.
- **Compatibility:** configs without `[roles]` keep the old routing behaviour.

## 7. Weak local model compensation (Ponytail, local harness practice)

- **Problem:** a 1.5–7B local model degrades with dozens of tools and long
  prompts.
- **Pattern:** deterministic harness logic compensates: fewer choices, shorter
  instructions, strict validation, read-before-edit, small tool results, and
  durable external state instead of keeping everything in context.
- **Implementation:** `is_weak_model` selects an essential tool subset
  (read/search/edit/verify/plan), compact rules, a lower output cap and a 6k
  tool-result cap; the full skill bodies are not injected.
- **Trade-offs:** some capabilities (LSP rename, subagents, git worktrees) are
  hidden from weak models by default.
- **Compatibility:** behaviour depends only on declared model metadata; no model
  name is special-cased beyond local/small signals.

## 8. Subagents with workspace isolation (OpenHands, Claude Code)

- **Problem:** parallel write agents corrupt each other's files.
- **Pattern:** read-only agents share context; write agents use isolated
  worktrees and return a patch.
- **Implementation:** `SubagentFactory` runs a real `AgentRuntime` per role,
  bounded by `max_delegations`; non-read-only roles create
  `.tv/worktrees/subagent-*`, collect a staged unified diff and remove the
  worktree. The parent reviews the patch through `apply_patch`.
- **Trade-offs:** worktree creation needs Git and adds latency; patches do not
  auto-apply.
- **Compatibility:** delegation is a tool plus a server endpoint; CLI/TUI need
  no new runtime.

## 9. LSP as first-class verification (Claude Code, Continue)

- **Problem:** text search is not semantic; "file written" is not "code
  compiles".
- **Pattern:** a standard LSP client with graceful fallback when no server is
  installed.
- **Implementation:** stdio JSON-RPC client with `initialize`, `didOpen`,
  diagnostics, definition, references, hover, document symbols, rename, code
  actions and formatting. Server config is explicit, auto-discovery probes
  well-known binaries, and a missing server is an explicit `unsupported` result.
- **Trade-offs:** one cold start per query; no incremental document cache; no
  workspace-wide pull diagnostics yet.
- **Compatibility:** no LSP dependency in the build; all tools degrade to a
  clear error.

## 10. Lifecycle hooks (Claude Code hooks, Gemini CLI extensions)

- **Problem:** policies that live only in prompts are advisory.
- **Pattern:** configured commands around lifecycle events with timeouts and
  failure policies.
- **Implementation:** `HookRunner` supports session-start, prompt-submit,
  plan, tool, file-write, verify, commit, error, approval and session-end
  events. Environment is filtered; output is redacted and recorded. A `block`
  failure vetoes the action; it never bypasses approvals.
- **Trade-offs:** hooks are trusted local code; they run outside the sandbox.
- **Compatibility:** no hooks means zero overhead; unknown event names fail
  config validation.

## 11. TUI information architecture (Claude Code, OpenCode, Codex TUI)

- **Problem:** a single scrolling column hides sessions, task state, context
  pressure and warnings.
- **Pattern:** persistent navigation sidebar, conversation center, contextual
  inspector, composer and status bar; collapse panels on small terminals.
- **Implementation:** responsive Ratatui layout: sidebar + inspector at
  ≥100×22, single column below; plan/session/task sidebar; runtime/context/
  tools/warnings inspector; state/branch/plan/mode footer. Render tests cover
  120×40, 100×30, 80×24 and 48×12.
- **Trade-offs:** more draw code and a larger test surface; no mouse support.
- **Compatibility:** existing key bindings remain; new Ctrl+P/T/R/L shortcuts.

## 12. Observability and evaluation (SWE-bench, Terminal-Bench, Replay)

- **Problem:** capability claims without measurement are marketing.
- **Pattern:** record model/tool/timing/failure events; measure task success,
  test pass rate, edit success, retries, context use and false completion on
  reproducible fixtures.
- **Implementation:** run metrics table and `usage_summary`/`usage_by_model`,
  `RunReport.warnings`/`states`, existing trajectory eval harness, and a
  deterministic test suite for plans, checkpoints, patches, hooks, LSP framing
  and TUI layouts. Replay ingestion is unchanged.
- **Trade-offs:** no bundled SWE-bench runner yet; benchmarks remain task-local.
- **Compatibility:** old runs lack metrics rows until re-saved.

## 13. Protocol and ecosystem choices

- **MCP:** kept as the extension transport (stdio/HTTP, OAuth client
  credentials, timeouts). Tools are merged into the allowlist per server and
  still pass through validation/policy. MCP resources and prompts are exposed as
  tools (`mcp_list_resources`, `mcp_read_resource`, `mcp_list_prompts`,
  `mcp_get_prompt`).
- **Agent Skills:** kept `SKILL.md` discovery with progressive disclosure and
  signed registry installation. Hooks and commands are separate so a skill
  cannot silently change security policy.
- **ACP:** not implemented; the loopback HTTP API plus typed events is the
  current client contract. An ACP adapter would be a thin translation layer.
- **Licensing:** no upstream source is vendored; patterns only.
