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

## Harness benchmark fixtures

`evals/bench-suite.json` contains six model-dependent cases over isolated
fixtures in `evals/fixtures/`. Each case names its workspace, profile, expected
status, required tools and answer/verification evidence.

```bash
# from the repository root, with a configured model
tv eval --suite evals/bench-suite.json
```

Reset the fixtures before a repeat run:

```bash
git checkout -- evals/fixtures
```

Measured dimensions: task success, verification pass rate, edit success,
tool-call accuracy, retry frequency, context consumption, latency, cost and
false-completion (a `completed` report whose verification failed). A run of
these fixtures against a specific model is **not** claimed in this tree; the
suite is the reproducible harness for such a comparison. Harness-only checks
(`tv eval`) and mutation tests are deterministic and run in CI.

## Recorded run — 2026-12-14

Suite: `evals/bench-suite.json` (6 isolated fixtures).
Harness: TechVerse Agent 0.2.0, `ollama/qwen2.5-coder:7b`, Windows x86_64.
Fixture isolation: each case runs in a temporary copy; source fixtures reset with
`node scripts/reset-bench-fixtures.mjs`.

| Metric | Value |
|---|---|
| Cases passed | **6 / 6** |
| Total input tokens | 32,047 |
| Total output tokens | 1,708 |
| Wall time | ~46 s |
| Retries / fallbacks | 0 model fallbacks |
| False completion | 0 |

Per-case tool evidence is stored in
`docs/benchmarks/2026-12-14-qwen2.5-coder-7b.json`. The first runs of the suite
exposed real harness issues (shared mutable fixtures, no file-content assertion,
empty final answers after successful verification, and weak-model multi-object
tool calls); those are fixed in the harness and the benchmark is now
reproducible.
