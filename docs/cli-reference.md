# CLI reference

Every command supports `--help`. Global flags: `--config <path>`, `--json`,
`--no-color`.

## Setup and health

```bash
tv init
tv doctor
tv status
tv tui
```

`tv` with no subcommand opens the TUI when attached to a terminal; otherwise it
prints a status summary. `tv tui` is explicit. The TUI is an interactive,
streaming agent chat with explicit tool approvals. Commands include `/help`,
`/status`, `/models`, `/model <n|key|auto>`, `/tools`, `/sessions`,
`/resume <id>`, `/export [path]`, `/clear`, `/new` and `/quit`. The palette is
Ctrl+K; Shift+Enter inserts a newline; Up/Down recalls prompts.

## Providers

```bash
tv provider list
tv provider add openai
tv provider add anthropic
tv provider add openrouter
tv provider add ollama
tv provider add custom --name gateway --base-url http://127.0.0.1:9000/v1
tv provider add openai --api-key 'sk-...'
tv provider test openai
tv provider models openai
tv provider remove openai
```

`add` attempts model discovery and persists discovered models. Use
`--no-discover` or `--model <id>` for manual control.

## Models

```bash
tv model list
tv model discover
tv model inspect openai/gpt-5-codex
```

## Agents

```bash
tv agent list
tv agent inspect engineer
```

Profiles are defined in configuration; they are not separate processes.

## Run and plan

```bash
tv run [options] "task description"
tv run --profile engineer --mode autonomous --workspace PATH "task"
# Put flags before the task: the task is a trailing argument vector.
tv run "task" --yes                 # explicit non-interactive approval
tv run "task" --verify "cargo test" --verify "cargo clippy"
tv run --resume <session-id>        # continue with the session's last user task
tv run "task" --session <id>        # continue a persisted session id
tv run --model ollama/qwen2.5-coder:7b "task"  # pin a configured model
tv run --stream "task"              # stream model deltas when supported
tv plan "task"                      # read-only plan mode
```

Exit codes: `0` completed, `1` failed/verification failed/budget exceeded,
`2` CLI usage error (from clap).

`--json` prints the full `RunReport`, including model, usage, context stats,
verification results and status. `--stream` prints deltas to stdout and falls
back to a normal response when the provider does not implement streaming.

## Chat

```bash
tv chat [--profile engineer] [--workspace PATH] [--session ID] [--yes]
```

`/exit`, `/quit`, `/help`.

## Skills

```bash
tv skill list
tv skill install ./skills/rust-verification
tv skill install --git https://github.com/example/skills --ref main
tv skill update rust-verification
tv skill remove rust-verification
tv skill inspect rust-verification
tv skill search verification
tv skill search verification --registry https://example/skills.json
tv skill install --registry https://example/skills.json --name rust-verification --sha256 <hex>
tv skill validate ./path/SKILL.md
```

Local installs copy the whole skill directory, including `references/` and
other non-executed assets. Git installs also record provenance and support
`tv skill update`. A searchable remote registry and signature policy are not
implemented.

## MCP

```bash
tv mcp list
tv mcp add filesystem --command npx --arg -y --arg @modelcontextprotocol/server-filesystem --arg .
tv mcp add remote --url http://127.0.0.1:9001/mcp \
  --oauth-token-url https://issuer/token --oauth-client-id client \
  --oauth-client-secret-env MCP_OAUTH_SECRET --oauth-scope mcp.tools
tv mcp test filesystem
tv mcp inspect filesystem
tv mcp remove filesystem
```

`test` performs a real `initialize` + `tools/list` handshake. The agent runtime
also connects enabled servers at startup and exposes their tools as
`mcp__<server>__<tool>`.

## Memory

```bash
tv memory search "focused tests"
tv memory search "wal" --project demo --limit 5
tv memory add "Use WAL for local state" --kind decision --project demo --tags storage,sqlite
tv memory add "..." --no-embed          # skip vector generation
tv memory search "durability" --semantic
tv memory embed --limit 500             # backfill embeddings
tv memory embed --provider openai --model text-embedding-3-small  # re-embed/migrate
tv memory list
tv memory delete <id>
```

Memory is local SQLite with FTS5. If `[memory]` configures an embedding
provider/model, `tv memory add` stores a vector, `--semantic` uses cosine
similarity, and runtime retrieval combines semantic + lexical hits. It is
retrieved into context only while it fits the token budget. Without embeddings,
all retrieval is lexical and that limitation is explicit.

## Replay

```bash
tv replay list
tv replay inspect <recording-id>
tv replay local
```

`list`/`inspect` use the collector when available; `local` lists JSONL fallback
recordings written by `tv`.

## Local inference

```bash
tv local detect                 # RAM, NVIDIA GPUs, model-class recommendation
tv local plan                   # llama.cpp/vLLM argv with KV/speculative flags
tv local serve --dry-run        # print without starting
tv local serve                  # foreground local server
```

Configure `[local]` in `config.toml`. `kv_cache` sets llama.cpp
`--cache-type-k/v`; `draft_model` + `speculative_tokens` add speculative
decoding flags. vLLM uses `--enable-prefix-caching` and
`--speculative-model`. Hardware/model-fit estimates are guidance, not promises.

## Evaluation and integrations

```bash
tv eval                       # offline harness invariant checks
tv eval --json                # machine-readable checks
tv eval --suite evals/example.json   # real model/trajectory scoring
tv integrations               # adapter availability
tv integrations --probe       # execute read-only capability/status probes
```

`--probe` calls Vaulta capabilities, TRICS status (in the current workspace) and
Replay health. It returns nonzero if an enabled integration fails.

`tv eval` is not a model-quality benchmark. It checks config, storage, context
task preservation, path policy, redaction, tool registry and skill loading.
Sandboxing is configured under `[security]` (`sandbox = "auto"` by default;
`docker` requires `sandbox_docker_image`). `--suite` runs real model trajectories
and scores status, answer substrings, tool-call count/names and verification.

## Configuration

```bash
tv config show
tv config validate
tv config explain
tv config set context.max_context 16000
```

## API server

```bash
tv serve                 # read-only by default
tv serve --allow-writes  # explicit writes; set TV_SERVER_TOKEN
```

Endpoints are documented in [agent-protocol.md](agent-protocol.md).

## Completions

```bash
tv completions powershell
tv completions bash
tv completions zsh
tv completions fish
```

## Diagnostics behavior

`tv doctor` checks configuration, local database, credentials, enabled providers,
model count and integration binaries. It does not make network calls. A
missing optional integration is reported as unavailable, not as success.
