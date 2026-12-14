# Ecosystem integrations

All integrations are optional. Missing binaries are reported, never treated as a
clean result. Contracts are parsed and tested against the real response shapes
documented in [ecosystem-audit.md](ecosystem-audit.md).

## Vaulta

Build/install from the Vaulta repository:

```bash
cd vaulta
cargo install --path crates/vaulta-cli
vaulta --json doctor
```

Configure:

```toml
[integrations.vaulta]
enabled = true
command = "vaulta"
timeout_seconds = 30
```

Used by the model through `vaulta_advise` (one compact context bundle) and
`vaulta_search` (targeted lookup). The adapter calls:

```bash
vaulta --json advise "<task>" --budget 1200 --limit 5 [--project <name>] [--tech <name>]
vaulta --json search "<query>" --limit 10 [--project <name>]
vaulta --json show <id>
vaulta --json list --limit <n>
vaulta --json capabilities
```

`vaulta_advise` returns `vaulta.advise/v1`: best workflow, reusable commands,
templates with missing variables, risk warnings and next read-only lookups,
trimmed to the requested token budget.

It never calls `vaulta run`, capture or any mutating command. A retrieved
command is evidence for the model; the harness does not execute it.

Example:

```bash
tv run "find the saved command for rebuilding Docker services" --profile engineer
```

## TRICS

```bash
cd trics
cargo install --path crates/trics-cli
trics init
trics atlas index .
trics --format json status
```

Configure:

```toml
[integrations.trics]
enabled = true
command = "trics"
timeout_seconds = 120
```

Tools:

- `trics_brief` -> `trics --format json brief "<task>" --budget 1600 --files 8`
  (one token-budgeted briefing: relevant files/symbols, impact, hotspots, tests,
  findings, architecture and next queries; `trics.brief/v1`)
- `trics_status` -> `trics --format json status`
- `trics_search` -> `trics --format json atlas search "<query>"`
- `trics_impact` -> `trics --format json atlas impact [--file <path>]`

The adapter runs with the workspace as cwd. It does not run Docker mutations or
modify source. `trics guard`/`lens` can be run by a human or a separate
workflow; the harness currently exposes read-only status/search/impact.

## Replay

Start the collector from the Replay repository:

```bash
cd replay
cargo run -p replay-core --bin replayd
# token is created under the collector data directory, for example:
# <data>/session.token
export REPLAY_TOKEN="$(cat .data/session.token)"
```

Configure:

```toml
[integrations.replay]
enabled = true
base_url = "http://127.0.0.1:7432"
token_env = "REPLAY_TOKEN"
application = "techverse-agent"
```

The harness sends redacted `tv.*` events to `POST /api/v1/ingest` in batches of
500. If the collector is unavailable, events are still written to
`<TV_HOME>/recordings/<run_id>.jsonl`. A Replay failure does not change the
agent result.

Tools:

- `replay_digest` -> `GET /api/v1/recordings/{id}/digest?budget=1200`, or the
  latest recording when no id is given. Returns `replay.digest/v1`: first
  observed error, grouped failure signatures, slow spans, trace shape, timeline
  and evidence limits. Structural evidence only, not causal proof.
- `replay_status` -> `GET /api/v1/health`.

Inspect:

```bash
tv replay list
tv replay inspect <recording-id>
tv replay digest [<recording-id>] [--budget 1200]
tv replay local
```

## TechVerse `tech-debt` engine (optional, proprietary)

The engine is in `aydoesmr/crates/td-*` and is licensed Proprietary. Do not copy
it into an MIT distribution. Build it from its own licensed checkout:

```bash
cd aydoesmr
cargo build --release -p td-cli
# binary: target/release/tech-debt
```

Configure an installed binary:

```toml
[integrations.techverse_engine]
enabled = true
command = "tech-debt"
timeout_seconds = 180
```

Tool: `techverse_analyze` invokes:

```bash
tech-debt analyze <path> --format json
```

and parses `DirectoryAnalysis`. This is an optional adapter, not a dependency.
TRICS remains the open-source analysis path.

## Combined example

```bash
# from a project with Vaulta/TRICS installed
tv run "review the auth change; use TRICS impact, then suggest focused tests" \
  --profile reviewer --verify "cargo test"
```

The model calls `trics_brief` / `vaulta_advise` / `replay_digest` first for
compact context, then falls back to `trics_impact`, `vaulta_search`, `read_file`
and other local tools. Every result is evidence; the final report must state
what was actually run and any tool/index limitation.

## Live smoke

With the workspace Vaulta/TRICS release binaries built:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/smoke-integrations.ps1
```

It uses temporary `VAULTA_HOME`/`TRICS_HOME` directories, initializes/indexes a
throwaway TRICS project, and calls `tv integrations --probe`. It never touches
the real command/analysis databases.

## Environment checklist

```bash
tv doctor
tv provider test <name>
tv integrations --probe
trics --format json status
vaulta --json doctor
curl -s http://127.0.0.1:7432/api/v1/health
```

If a binary is missing, install it or disable the adapter. The harness will not
invent findings or claim the integration ran.
