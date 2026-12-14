# Plugins

A plugin is a filesystem manifest that declares an MCP transport. TechVerse
reuses the existing MCP client for connection, timeouts, namespacing and tool
execution, so a plugin never receives broader access than an explicitly
configured MCP server.

Discovery locations, in order:

1. `<agent-data>/plugins/<name>/plugin.toml`
2. `<workspace>/.tv/plugins/<name>/plugin.toml`

Duplicate names between locations are rejected. An entry already present in the
`[mcp_servers]` configuration always wins and is never overridden by a plugin.

## Manifest

```toml
name = "git-tools"
version = "1.0.0"
description = "Repository helpers exposed as MCP tools"
requires_agent = "0.2.0"   # informational
enabled = true

# Exactly one transport:
command = "npx"
args = ["-y", "@example/git-mcp"]
# or:
# url = "https://example.com/mcp"
# [headers]
# Authorization = "Bearer ${TOKEN}"  # literal value; no shell expansion
```

Rules:

- `name` is required, non-empty and contains no whitespace.
- Exactly one of `command` or `url` must be present.
- `url` must be `http(s)`.
- stdio plugins are spawned as a program plus argument array; there is no shell
  interpolation.
- A malformed manifest fails startup with a precise error instead of being
  ignored.

## Install, validate, remove

```bash
# local directory or Git
tv plugins install ./my-plugin
tv plugins install --git https://example.com/plugin.git --reference main
# integrity and signature pins
tv plugins install ./my-plugin --sha256 <sha256-of-plugin.toml> --public-key <base64-key>
tv plugins update my-plugin
tv plugins validate ./my-plugin/plugin.toml --public-key <base64-key>
tv plugins remove my-plugin --yes
tv plugins
tv plugins --json
```

Install copies regular files only (no symlinks), rejects trees over 500 files or
50 MiB, refuses an existing name unless `--force`, and writes a manifest failure
as a precise error. `--public-key` requires a detached `plugin.toml.sig`
containing a base64 Ed25519 signature over the exact manifest bytes. Removal
requires `--yes` and rejects path separators in names.

`tv doctor` also reports plugin status through the MCP/plugin summary.

## Security contract

- Plugins are not sandboxed beyond the MCP child-process boundary; only install
  manifests you trust.
- A plugin's tools pass through the same approval policy, tool allowlist and
  argument validation as built-in tools.
- Plugins cannot modify agent configuration, security policy or enable
  themselves.
- HTTP headers are literal configuration values; environment expansion is not
  performed.

## Limitations

Updates reinstall from the recorded local path or Git URL; a recorded public key
stays pinned. There is no marketplace. Signature verification is
opt-in (a pinned public key); installation does not prove the signer is trusted.
Isolation is the MCP child process. Use the existing MCP OAuth configuration for
authenticated remote servers.
