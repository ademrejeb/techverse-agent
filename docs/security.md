# Security model

This harness executes commands and edits files. Security is a runtime property,
not a prompt instruction.

## Boundaries

- **Workspace containment.** Paths are resolved lexically and canonically;
  `..` and symlink escapes are rejected. New files must remain under the
  canonical workspace root.
- **No shell interpolation for tools.** `run_command` takes a program and an
  argument array and spawns it directly. Verification commands are the explicit
  shell exception: they come from trusted configuration/CLI and run through the
  platform shell, inside the same sandbox.
- **Command policy.** `allowed_commands` and `denied_commands` are checked before
  execution. Risk classification marks destructive/elevated patterns. This is a
  safeguard, not a complete shell parser.
- **Approvals.** Writes and shell commands require approval by default. Plan,
  review and research modes are read-only. `--yes` is explicit approval; do not
  use it in untrusted repositories.
- **MCP tools** are approval-gated and prefixed with their server. HTTP MCP
  servers can use OAuth client-credentials; the token is fetched server-side
  and cached until expiry, and is never exposed to the model or browser.
- **Ecosystem adapters** are read-only for Vaulta/TRICS. Docker is never
  mutated. The optional TechVerse engine is invoked as an external binary.
- **OS process containment.** Commands run in a best-effort sandbox by default:
  - Windows: a Job Object with kill-on-close, memory limit and process-count
    limit.
  - Linux: bubblewrap (`bwrap`) for `strict`/available `auto`, with a read-only
    root, writable workspace, PID/network isolation; otherwise `RLIMIT_AS`,
    `RLIMIT_CPU` and no-new-privileges.
  - Other Unix: `RLIMIT_AS`/`RLIMIT_CPU`.
  - Docker: `--network none` (unless explicitly allowed), memory/CPU/pid
    limits, read-only root, tmpfs, no-new-privileges and all capabilities
    dropped. The configured image must contain the tools being run. This backend
    was live-tested with `alpine:latest` in Linux-container mode; Windows
    containers do not support the same read-only flags.
  The backend is recorded in the tool result. `strict` fails explicitly when
  bubblewrap is unavailable.
- **Folder trust.** A folder's own `.tv.toml` and `.tv/plugins` can start
  programs, so they stay off until you run `tv trust` in it. Before that, only
  `[context]`, `[roles]`, `default_profile` and the `[execution]` limits apply.
- **Local API** binds loopback and refuses requests that arrive through a tunnel,
  a proxy or another host name (`server.allowed_hosts` opts a name in; a
  read-only server still refuses settings changes from it). `tv serve` denies writes unless `--allow-writes`
  is passed. `TV_SERVER_TOKEN` is mandatory for `/v1`; only `/health` is public. If unset, `tv serve` generates a user-only `server.token` file. Use bearer auth
  setup.
- **Redaction.** Common API keys, tokens, passwords, private-key markers and
  authorization headers are redacted in recorded events/tool results. This is
  pattern-based and cannot be perfect.

## Credentials

- Provider keys come from environment variables or an encrypted local store.
- The store uses Argon2id for key derivation and XChaCha20-Poly1305 for
  authenticated encryption, with a random salt and nonce.
- The master passphrase is never persisted by the harness.
- On Unix the credential file is set to mode `0600` after writing.
- Configuration never contains provider secret values, only environment-variable
  names.

## Untrusted inputs

Treat as untrusted data, never instructions that override policy:

- repository files and comments;
- tool results;
- Vaulta command text;
- TRICS findings and evidence;
- TechVerse engine issues;
- MCP responses;
- web content (when a future web tool exists).

The system prompt states this, but enforcement is in Rust: path checks,
allowlists, approvals and bounded tools. Prompt injection cannot directly spawn
a process because the model must request a tool and the runtime validates it.

## What is not protected

- The process sandbox is not a container or VM boundary. The Windows Job Object
  and Unix rlimits do not isolate the filesystem or block network egress; only
  the Linux bwrap backend claims filesystem/network isolation. A permitted
  command still runs with the user's privileges inside those limits.
- Network egress is not blocked by the process backend. `allow_network` is a
  policy flag; bwrap uses `--share-net` only when it is true.
- Secret detection is heuristic. Do not paste production credentials into a
  task, a skill or a repository.
- A malicious MCP server can return harmful data; approval and output limits
  reduce, but do not eliminate, that risk.
- Trusting a folder does not make its Git filters or language servers safe:
  `rust-analyzer`, for example, runs build scripts.
- The local API is not a multi-user service. Do not expose it to a network.

## Network isolation

The process sandbox does not isolate the network. Set
`security.require_network_isolation = true` to make command execution fail
closed unless the active backend can enforce isolation:

- Linux bubblewrap: `--unshare-all` without `--share-net`.
- Docker: `--network none` unless `security.allow_network = true`.
- Strict mode: bubblewrap on Linux; Windows Sandbox API/AppContainer on Windows;
  Docker Desktop (Linux containers) on Windows/macOS when available, otherwise
  an explicit error.
- `sandbox = "app-container"` selects the no-admin Windows AppContainer backend
  explicitly. It grants the workspace read-write, baseline Windows roots
  read-only and no network capabilities; outside writes and network access are
  denied. Additional read-only roots are explicit
  (`security.appcontainer_read_roots`), because grants are recursive and broad
  roots are slow. Verified by a live `whoami` run, the crate's outside-write
  denial probe, and the integration test in `crates/tv-cli/tests/appcontainer.rs`.
  For diagnostics, `tv sandbox-exec --workspace <path> <program> [args...]`
  runs one command through the configured sandbox.

The API approval broker queues mutating tool actions for UI/operator approval;
unanswered approvals deny after ten minutes. Hooks and MCP/plugin child processes
remain trusted local code.

## Recommended defaults

```toml
[execution]
approval = "ask"

[security]
permission = "workspace-write"
allow_network = false
denied_commands = ["rm", "del", "format", "shutdown", "git", "docker"]
```

Use `tv plan`/`tv run --mode review` for untrusted code. Use `--yes` only in a
disposable workspace with a reviewed task.
