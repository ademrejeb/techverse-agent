# Changelog

## 0.1.0 — 2026-12-12

Initial vertical slice:

- Rust workspace with core contracts, config, encrypted credentials, token/context engine, routing and policy.
- OpenAI-compatible, Anthropic and Ollama providers with discovery and capability metadata.
- Bounded agent loop with tools, approvals, verification, skills, MCP stdio/HTTP, SQLite memory and Replay event recording.
- Read-only adapters for Vaulta, TRICS and the optional proprietary TechVerse `tech-debt` engine.
- CLI, read-only Ratatui dashboard, loopback HTTP API and thin VS Code client.
- Offline tests, mock-provider end-to-end test, MCP/Replay mock tests and CLI smoke test.

Added after the initial slice: SSE streaming CLI, offline `tv eval`, live integration probe, git-installed/updatable skills, TRICS diagnostics in the VS Code client, and the suite `/agent` console/health card.

Known gaps: embeddings, model-quality eval/benchmarks, prompt caching, OAuth MCP, OS sandbox.
