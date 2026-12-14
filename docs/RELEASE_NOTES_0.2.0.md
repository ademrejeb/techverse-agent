# TechVerse Agent 0.2.0

First production-harness release.

## Highlights

- Validated agent lifecycle, durable plans/tasks, checkpoints and interruption
  recovery.
- Atomic hashline editing, unified patches, git/worktree tools, LSP diagnostics
  and format-on-write, worktree-isolated subagents and lifecycle hooks.
- File-undo journal (`tv undo`, TUI `/undo`, desktop Changes) and an interactive
  API approval queue with a desktop dialog.
- Replay timeline, plugin install/update/remove with Ed25519 signatures, MCP
  resources/prompts.
- Windows AppContainer isolation (no admin, filesystem boundary, no network
  capabilities) plus bwrap/Docker strict modes.
- Tauri 2 desktop: workspace, sessions, plans, changes/undo, replay, metrics,
  tools, catalog, approvals.
- Isolated benchmark suite; real run on `qwen2.5-coder:7b`: **6/6** cases,
  ~46 s, 32,047 input / 1,708 output tokens.

## Artifacts

- `tv-0.2.0-windows-x86_64.zip` — CLI/TUI/server, docs, example config.
- `techverse-agent-desktop-0.2.0-x64-setup.exe` — NSIS desktop installer.
- `techverse-agent-desktop-0.2.0-x64-setup.exe.sig` — Tauri updater signature.
- `techverse-agent.cer` — public self-signed code-signing certificate.
- `techverse-agent-0.2.0-source.tar.gz` — source archive.
- `SHA256SUMS.txt`.

## Verification

`cargo fmt --check`, clippy all targets with `-D warnings`, 126 tests, release
build, desktop frontend build, Tauri build and NSIS bundle, live AppContainer
integration. Windows installer and desktop exe carry an Authenticode signature
from the project self-signed certificate. Public trust requires replacing it
with a CA-issued certificate. Tauri updater `.sig` is generated after
Authenticode signing.

## Upgrade notes

Schema v3; existing databases are backed up as `<db>.bak-vN` before migration.
Old configs and run reports load. `write_file` now requires `expected_sha256` or
`overwrite=true` for existing files.
