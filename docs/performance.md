# Performance notes

These are measured results, not targets or estimates. Environment:

- Windows 10.0.26300, x64
- Rust 1.97.1, `--release`
- Local SSD; no network calls in the measured paths

## CLI startup

`target/release/tv.exe --version`, seven PowerShell `Measure-Command` runs:

```text
14.0 ms
10.8 ms
10.8 ms
11.5 ms
12.1 ms
11.3 ms
11.2 ms
```

This is process startup plus argument parsing; it does not load providers or
connect to a model.

## Context assembly

`cargo run --release -p tv-core --example context_bench`:

```text
context_bench: 10000 messages in, 288 kept, 9714 dropped, 20399 tokens used / 20400 budget, 350.7µs
```

The debug build measured `715.2µs`. The benchmark measures context budgeting and
normalization only; token estimation is conservative and not a provider
tokenizer.

## What is not measured

- Model latency, throughput or quality. No LLM API benchmark was run.
- TUI startup. The interactive TUI was smoke-tested through a PTY and with a
  live task, but startup time is not benchmarked.
- Full repository indexing; that belongs to TRICS and is measured there.
- Memory retrieval at 10k+ records. The schema has indexes/FTS5; semantic
  retrieval is a bounded local cosine scan, not an ANN benchmark.

Do not use these numbers to claim agent task performance. Reproduce them on your
machine before making decisions.
