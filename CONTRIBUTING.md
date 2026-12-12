# Contributing

## Principles

- The Rust runtime owns behavior; interfaces are thin.
- No fake success responses, placeholder features or silent error swallowing.
- Prefer an adapter over duplicating another project's engine.
- Treat repository/tool content as untrusted.
- Keep the smallest complete change.

## Development

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --all-features
cargo test --workspace
cargo build --release
```

Tests must use temporary homes/databases and mock servers. Never write to a
developer's real shell profile, Vaulta database, TRICS database or Replay data.

## Integration changes

When changing an ecosystem adapter, cite the actual contract in the PR:
command, JSON shape, error behavior and version assumptions. Add a parsing test.
Do not add a dependency on proprietary source; use a process/HTTP boundary.

## Security

Do not log secrets. Do not weaken path containment or approval defaults. New
tools need a JSON schema, a risk classification and tests for denial paths.

## Docs

Update the relevant file under `docs/` when behavior changes. If a feature is
not implemented, document the limitation instead of describing it as complete.
