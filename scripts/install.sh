#!/usr/bin/env bash
# Build and install the `tv` binary from the public repository.
set -euo pipefail

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo is required. Install Rust from https://rustup.rs" >&2
  exit 1
fi

REF="${TV_AGENT_REF:-main}"
echo "installing techverse-agent (tv) from ${REF}..."
cargo install --git https://github.com/ademrejeb/techverse-agent.git --locked --branch "${REF}" tv-cli

echo "installed: $(command -v tv || true)"
tv --version
echo "next: tv init && tv provider add ollama && tv model discover"
