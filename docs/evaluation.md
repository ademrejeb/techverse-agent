# Evaluation

## What `tv eval` is

`tv eval` is an **offline harness invariant check**, not a model-quality
benchmark. It needs no API key and no network. It verifies:

- configuration and profile references validate;
- the local SQLite store opens and initializes;
- bounded context preserves the current task;
- workspace policy blocks `../` traversal;
- common credential patterns are redacted;
- the built-in tool registry is populated;
- the skill registry loads.
- configured sandbox limits are valid (actual command containment is covered by
  sandbox tests).

It returns nonzero if an invariant fails and supports `--json`.

```bash
tv eval
tv eval --json
```

## Trajectory suites

`tv eval --suite evals/example.json` runs real agent executions against the
configured provider. Each case can assert:

- `status`;
- `answer_contains`;
- `min_tool_calls` and `tool_names`;
- `require_verification_success`;
- workspace, profile, mode and verification commands.

The result is `{passed,total,ok,cases}` with `--json`; any failure returns
nonzero. This is a real model/trajectory evaluation, not a hardcoded score.
See [evals/README.md](../evals/README.md).

## Local inference evaluation

`tv local detect` measures RAM/VRAM and recommends a model class. It does not
claim a speed or token/sec benchmark; run the local engine and measure it.
`tv local plan` exposes KV-cache, flash-attention, GPU-layer and speculative
decoding flags without pretending every engine supports every flag.

## What is still not measured

- Model answer quality, task success rate, or trajectory efficiency.
- Tool-call correctness against a hidden grader.
- Latency or cost of a live provider.
- Local inference throughput.

The harness records each real run and its events in SQLite/Replay, so a future
trajectory evaluation layer can use those records. Claiming a model-quality
benchmark without running one would be fabricated; this project does not do
that.

## Reproducible performance measurements

- `cargo run --release -p tv-core --example context_bench` measures context
  assembly.
- `target/release/tv --version` measures CLI process startup.
- Results and methodology are in [performance.md](performance.md).

## Integration smoke tests

- `scripts/smoke-integrations.ps1` runs the installed Vaulta and TRICS binaries
  against temporary homes/projects and calls `tv integrations --probe`.
- Unit tests use mock HTTP servers for providers, MCP and Replay so the standard
  test suite never depends on external services.

## Future work

A real eval layer should add recorded task fixtures, acceptance criteria,
trajectory replay, model/tool-call scoring and regression gates. It must run
against a pinned model/provider configuration and report failures, not just a
single aggregate score.
