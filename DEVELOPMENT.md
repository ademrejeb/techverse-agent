# Development status

## Current state

A working vertical slice, not a scaffold. The repository builds, formats, lints
and tests locally. No core feature is represented by a TODO or a hardcoded
success response.

### Implemented

- Cargo workspace: `tv-core`, `tv-providers`, `tv-memory`, `tv-integrations`,
  `tv-runtime`, `tv-server`, `tv-cli`.
- Configuration with defaults, project overlay, validation, `tv config set`.
- Encrypted credential store (Argon2id + XChaCha20-Poly1305) with atomic writes
  and repeated-save tests.
- Token/context engine with output reserve, memory/history trimming, tool-group
  normalization and budget tracking.
- Model router with capability/context/cost filters, strategies and upward
  escalation.
- OpenAI-compatible, Anthropic and Ollama providers; model discovery; preset
  catalog.
- Agent loop with bounded iterations/tool calls/tokens/cost, approvals,
  verification, retry/escalation and persisted reports/sessions/events.
- SSE streaming through the provider runtime, `tv run --stream` and `POST /v1/run/stream`.
- Offline `tv eval` invariant checks and `tv integrations --probe`.
- Live Vaulta/TRICS probe script (`scripts/smoke-integrations.ps1`).
- Local and git skill installation with update provenance.
- TRICS editor diagnostics and Atlas impact commands in the VS Code client.
- Suite launcher card, `/agent` console/proxy, health probe and start/stop scripts.
- Tools: filesystem read/list/search/write, git status/diff, executable+args
  command runner, skills, Vaulta/TRICS/TechVerse/Replay adapters, MCP proxies.
- Skills: `SKILL.md` frontmatter, local install/remove/validate, lazy bodies.
- MCP: stdio + HTTP JSON-RPC initialize/list/call, prefixed tools, approval.
- SQLite memory/FTS5, runs, events, sessions.
- Optional provider embeddings, local cosine vector search, semantic memory
  injection and `tv memory add/embed/search --semantic` (lexical fallback).
- OS sandbox: Windows Job Object, Unix rlimits/no-new-privileges, Linux
  bubblewrap (`strict`/`auto`) and optional Docker (`docker`). `run_command`
  and verification report their backend.
- Real model/trajectory eval suites (`tv eval --suite`) with status, answer,
  tool-name and verification assertions.
- Anthropic prompt-cache markers (`prompt_cache`) and OpenAI automatic caching.
- MCP HTTP OAuth client-credentials with token caching/expiry.
- Remote skill registry JSON fetch, search/install, SHA-256 integrity pins and
  optional Ed25519 signatures.
- Local IVF ANN index for semantic memory.
- Hardware-aware `tv local detect/plan/serve` with llama.cpp/vLLM KV-cache,
  flash-attention, GPU-layer and speculative-decoding flags.
- Live Docker sandbox, TRICS Docker Lens, Vaulta search/TRICS impact, local
  Ollama model run and VSIX packaging.
- Replay ingest with batching and local JSONL fallback.
- CLI: init, doctor, status, providers, models, agents, run, plan, chat, skills,
  MCP, memory, replay, config, serve, completions, TUI.
- Read-only Ratatui dashboard (overview/runs/models/integrations).
- Loopback HTTP API with optional token auth and read-only default.
- Thin VS Code extension (plain JavaScript, no duplicated analysis).

### Verification run

```text
cargo fmt --all --check          # clean
cargo clippy --workspace --all-targets --all-features  # clean
cargo test --workspace           # 61 tests passed
cargo build --release -p tv-cli  # success
cargo run -p tv-core --example context_bench
```

Actual measured results are in [docs/performance.md](docs/performance.md).

The end-to-end test starts a mock OpenAI-compatible server, runs a tool call
(`read_file`), feeds the tool result back, asserts the final answer, checks
token usage and verifies that the run/report/recording were persisted.

### Not implemented / honest gaps

- Actual local-engine benchmark results; flags/plans are implemented but no
  llama.cpp/vLLM model was launched in this environment.
- ANN quality/recall benchmarking against a larger labelled set.
- Larger model-quality dataset/regression gates; suites exist but no benchmark corpus.
- Full live smoke of Vaulta search and TRICS impact/guard (the probe script
  checks capabilities/status; the workspace binaries are available).
- Interactive authorization-code MCP OAuth and resources/prompts/sampling.
  OAuth client-credentials and HTTP reconnect retry are implemented.
- Windows Job Object remains containment, not AppContainer/VM isolation.
  Docker sandbox/Lens were live-tested in Linux-container mode; Windows
  containers are not supported by the current Docker flags. Network isolation is
  bwrap/Docker only.
- Detached signatures use a registry/pinned Ed25519 key; key distribution and
  marketplace policy are not provided.
- VS Code extension is not marketplace-packaged; diagnostics require local TRICS.
- Live adapter probe against the workspace Vaulta/TRICS binaries passed;
  `scripts/smoke-integrations.ps1` reproduces it. Replay collector was not
  running for the probe.
- Live provider tests; no API keys were used. Provider parsing is tested against
  mock HTTP servers.

### Decisions

- Do not fork/vendor the proprietary TechVerse `tech-debt` engine. Consume it as
  an optional external binary; use TRICS for the open-source analysis path.
- Keep all ecosystem adapters read-only unless a human explicitly runs a
  mutating command outside the harness.
- Treat model/tool output as untrusted; approval and path policy are enforced in
  Rust.
- Keep the CLI as the primary interface; TUI is read-only; editor clients are
  thin.

### Next concrete tasks

1. Add approval callbacks and resumable tool calls to the streaming API.
2. Add provider tokenizer adapters and prompt-cache prefix management.
3. Extend `tv eval` into a trajectory/eval harness with optional live model runs.
4. Add live Vaulta search/TRICS impact tests (probe already covers status).
5. Add TRICS editor diagnostics to the VS Code extension.
6. Validate Docker sandbox on CI with a real daemon; add AppContainer hardening.
7. Add retention/pruning for events and recordings.

## Commands

```bash
cargo fmt --all
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features
cargo test --workspace
cargo build --release
cargo run --release -p tv-core --example context_bench
```
