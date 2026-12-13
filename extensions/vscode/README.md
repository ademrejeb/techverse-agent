# TechVerse Agent — VS Code extension

A thin client. The Rust `tv` binary owns providers, routing, context, tools,
memory and verification. The extension never re-implements analysis.

## Install (development)

```bash
cd extensions/vscode
npx @vscode/vsce package
code --install-extension techverse-agent-0.1.0.vsix
```

A packaged VSIX is produced by `npx @vscode/vsce package` (local artifact:
`techverse-agent-0.1.0.vsix`). Or copy this folder into your VS Code extensions
directory. Ensure `tv` is on
`PATH`, or set `tv.executable` in settings.

## Commands

- **TV: Run Agent Task** opens a terminal with `tv run "<task>"`; approvals and
  output remain visible.
- **TV: Plan Task (Read-only)** uses `tv plan`.
- **TV: Show Agent Status**, **TV: Show Models** and **TV: Show Configuration**
  call the CLI's JSON contract.
- **TV: Doctor** runs diagnostics.
- **TV: Refresh TRICS Diagnostics** runs the read-only `trics --format json
  editor` protocol and publishes findings through the VS Code Diagnostics API.
- **TV: Show Change Impact for Active File** runs TRICS Atlas impact and opens
  the JSON report.
- **TV: Start Local API Server** runs `tv serve --allow-writes`; the server is
  bound to loopback and can be protected by `TV_SERVER_TOKEN`.

Set `tv.tricsExecutable` if `trics` is not on `PATH`. Diagnostics are delegated
to TRICS; this extension never reimplements analysis.

The local API is documented in `docs/agent-protocol.md`.
