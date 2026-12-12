#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ! -x target/release/tv ]]; then
  echo "TechVerse Agent is not built. Run: cargo build --release -p tv-cli" >&2
  exit 1
fi
exec target/release/tv serve
