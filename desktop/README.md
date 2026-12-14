# TechVerse Agent desktop

Tauri 2 + React + TypeScript shell over the existing loopback API. It does not
embed a second runtime or duplicate agent logic.

## Run

```bash
# terminal 1: the agent API (writes require --allow-writes)
cd ..
cargo run -p tv-cli -- serve
# the bearer token is printed, or read <data>/server.token

# terminal 2: desktop
cd desktop
npm install
npm run tauri dev
```

Open **Settings** and enter the API base URL (`http://127.0.0.1:8787`) and the
bearer token. The token is stored in the webview's localStorage, not in the
source tree.

## Screens

Overview, workspace (streaming run with profile/mode/model controls and an
approval dialog), sessions (search, transcript, continue), plans/tasks,
working-tree diff, recorded changes + undo, replay timeline, usage metrics,
tool registry, catalog (agents/skills/MCP/memory) and connection settings.

Approvals are served by `tv serve --allow-writes` at `/v1/approvals`; the
desktop polls while a run is active. Undo posts `/v1/undo` after an explicit
confirmation and refuses files changed after the run.

## Security contract

- Tauri capabilities grant only `core:default`.
- CSP allows network access only to loopback API origins.
- No shell, filesystem or SQL command is exposed to the webview.
- Approvals are enforced by the API/runtime. The desktop client cannot bypass
  them; a read-only server rejects writes even when the UI offers the action.

## Build

```bash
npm run build            # TypeScript + Vite production bundle
npm run tauri build      # executable + NSIS installer
```

Verified output:
`src-tauri/target/release/bundle/nsis/TechVerse Agent_0.2.0_x64-setup.exe`.

The installer is signed with the Tauri updater key via `tauri signer sign`
(`.sig` next to the installer). A trusted Authenticode certificate and an
auto-update endpoint are deployment credentials/topology, not committed here.
