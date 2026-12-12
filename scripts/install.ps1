# Build and install the `tv` binary from the public repository.
$ErrorActionPreference = "Stop"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo is required. Install Rust from https://rustup.rs"
}
$ref = if ($env:TV_AGENT_REF) { $env:TV_AGENT_REF } else { "main" }
Write-Host "installing techverse-agent (tv) from $ref..."
cargo install --git https://github.com/ademrejeb/techverse-agent.git --locked --branch $ref tv-cli
if ($LASTEXITCODE -ne 0) { throw "cargo install failed" }
tv --version
Write-Host "next: tv init; tv provider add ollama; tv model discover"
