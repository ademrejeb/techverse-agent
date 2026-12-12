# Ecosystem audit

This audit was performed against the actual repositories in the workspace, not
against their names or README claims. Paths are relative to the `archi`
workspace.

## Summary

| Project | Actual role | Contract used here | License | Integration state |
|---|---|---|---|---|
| Vaulta | Local command knowledge base | `vaulta --json search/show/list/capabilities` | MIT | Read-only adapter + tests |
| TRICS | Atlas/Lens/Guard engineering intelligence | `trics --format json status/editor/atlas search/impact` | MIT | Read-only adapter + tests |
| Replay | Execution recording/inspection | `POST /api/v1/ingest`, recording endpoints | Apache-2.0 | Event ingest + local fallback + test |
| TechVerse Rust engine (`aydoesmr/crates/td-*`) | Code-debt metrics and rules | `tech-debt analyze <path> --format json` | **Proprietary** | Optional external adapter; no source reuse |

## Vaulta

**Actual implementation.** Rust Cargo workspace with `vaulta-core`,
`vaulta-storage`, `vaulta-search`, `vaulta-shell`, `vaulta-security`,
`vaulta-sync`, `vaulta-cli`, `vaulta-tui`. SQLite/FTS5 storage, shell capture,
templates, workflows, projects, export/import, risk classification. The CLI has
a machine-readable JSON surface and an agent-facing capability manifest at
`vaulta --json capabilities`.

**Relevant contracts.**

- `vaulta --json search "<query>" [--limit N] [--project P]` returns
  `{query, hits:[{command, score, reasons, snippet}], took_ms, engine, notes}`.
- `vaulta --json show <id>` returns a command with `id`, `name`, `command`,
  `description`, `explanation`, `tags`, `technologies`, `projects`, `risk`,
  `favorite`, `usage_count`, timestamps.
- `vaulta --json list --limit N` returns `{commands:[...], count}`.
- `vaulta --json capabilities` explicitly excludes `run`, capture, edit and
  import; retrieval is read-only.

**Integration decision.** Adapter only. The harness never calls `vaulta run`,
never mutates the knowledge base and never executes a retrieved command. Search
results are evidence for the model, not instructions.

**Live check.** The workspace Vaulta release binary responded to
`vaulta --json capabilities` through `tv integrations --probe` (11 commands).
`scripts/smoke-integrations.ps1` reproduces this with temporary homes. Search/
show contract parsing is unit-tested; a live search smoke is a follow-up.

## TRICS

**Actual implementation.** Rust workspace with `trics-core`, `trics-storage`,
`trics-atlas`, `trics-lens`, `trics-guard`, `trics-engine`, `trics-integrations`,
`trics-cli`, `trics-tui`. Atlas indexes code with tree-sitter, builds graphs and
impact analysis; Lens talks to Docker; Guard scans secrets, dependencies, code,
Dockerfiles and IaC. The CLI exposes JSON and a read-only capability manifest.

**Relevant contracts.**

- `trics --format json status` returns project/root/git, file/symbol/edge counts,
  finding severity counts, Docker counts and recent analyses.
- `trics --format json editor` returns the editor protocol with diagnostics,
  changed files and summary.
- `trics --format json atlas search "<query>"` returns graph/symbol hits.
- `trics --format json atlas impact [--file <path>]` returns changed/affected
  components, evidence and tests.
- `trics --format json lens stats` returns real Docker container state, or an
  explicit failure when Docker is unavailable.
- `trics --format json capabilities` exposes only read-only commands.

**Integration decision.** Adapter only, executed with the workspace as cwd. The
harness does not duplicate Atlas, Lens or Guard. TRICS is the open-source
analysis path for the harness.

**Live check.** A temporary TRICS project was initialized and indexed; the
workspace TRICS release binary returned `1 files, 1 symbols, 0 open findings`
through `tv integrations --probe`. `scripts/smoke-integrations.ps1` reproduces
it. Docker Lens live behavior remains environment-dependent.

## Replay

**Actual implementation.** Rust `replay-core` library plus `replayd` collector
and `replay` CLI; SQLite event/recording storage; loopback token auth; TypeScript
and Python SDKs; web inspector. The collector binds locally and requires a
per-install token for all routes except health.

**Relevant contracts.**

- `GET /api/v1/health` (public liveness).
- `POST /api/v1/ingest` with header `x-replay-token` (or bearer), body
  `{application, environment, sessionId, name, appVersion?, gitCommit?, meta?,
  events:[{type, timestamp?, severity?, source?, payload, ...}]}`.
- `GET /api/v1/recordings`, `GET /api/v1/recordings/{id}`,
  `GET /api/v1/recordings/{id}/events`, stats/export/compare endpoints.

**Integration decision.** The harness emits redacted run events to Replay when
enabled. If the collector is unavailable or disabled, it writes the same events
to `recordings/<run_id>.jsonl`; it never silently discards the recording.
Replay is an observability sink, not a control plane: a Replay failure does not
change the agent's answer.

**Limitations.** Payload schemas are the harness's own event envelopes wrapped
in Replay event payloads. The harness does not implement Replay's SDK redaction
rules; it applies its own redaction before sending. Collector token configuration
is environment-based.

## TechVerse Rust engine (`tech-debt`)

**Actual implementation.** In `aydoesmr`, the Cargo workspace declares
`license = "Proprietary"`. Crates: `td-common`, `td-ast`, `td-metrics`,
`td-rules`, `td-cli`. The CLI binary is `tech-debt`; `analyze <path> --format
json` emits `DirectoryAnalysis` with `files_scanned`, `files_analyzed`,
`lines_analyzed`, `issues`, `issues_by_language`, `issues_by_rule`,
`total_complexity` and `duration_ms`. Issues include rule id/name, severity,
category, message, suggestion, file, line/column and snippet.

**Decision: do not fork it into this open-source harness.**

1. Its license is proprietary. Copying or re-licensing the source in a MIT
   repository would be a license violation.
2. The engine is already independently buildable and exposes a usable JSON CLI.
3. An external process boundary keeps the harness's dependency optional and
   avoids coupling release cycles.
4. TRICS (MIT) already provides open-source code intelligence for users who do
   not own the proprietary engine.

The adapter is disabled by default and documented as optional:

```toml
[integrations.techverse_engine]
enabled = true
command = "tech-debt" # an installed binary from a licensed TechVerse build
```

If the owner later relicenses the engine, a source-level adapter can be
reconsidered. Until then, "use it from there" is healthier than "fork it here".

## Shared integration principles

- Process or HTTP boundary; no duplicated analysis engines.
- JSON contracts are parsed into typed structs and tested.
- External tools are optional and fail explicitly.
- Read-only operations only for Vaulta/TRICS; Docker is never mutated.
- Untrusted output (commands, findings, tool results) is data, never policy.
- No adapter is allowed to bypass the harness's workspace/approval policy.

## Gaps and follow-up work

- Live smoke tests against installed Vaulta/TRICS/Replay binaries.
- Version negotiation/contract tests across releases.
- Optional Replay replay-correlation view in the TUI.
- TRICS editor diagnostics in the VS Code extension.
- A license-aware feature flag for the proprietary engine in distribution builds.
