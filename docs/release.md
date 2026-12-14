# Release and signing

## Artifacts

- `target/release/tv.exe` — CLI/TUI/server.
- `desktop/src-tauri/target/release/techverse-desktop.exe` — desktop shell.
- `desktop/src-tauri/target/release/bundle/nsis/TechVerse Agent_0.2.0_x64-setup.exe` — NSIS installer.
- `*.sig` — Tauri updater signature (Ed25519).
- Authenticode signature on the installer and desktop exe.

Packages and checksums are attached to the GitHub release. Build from source:

```bash
cargo build --workspace --release
cd desktop && npm ci && npm run tauri build
```

## Signing

The release artifact is signed in two layers:

1. **Authenticode** with the project code-signing certificate
   (`CN=TechVerse Agent, O=TechVerse, C=TN`). The private key is not in the
   repository; only the public `.cer` is distributable. A publicly trusted
   signature requires replacing this self-signed certificate with a CA-issued
   code-signing certificate for the publisher identity.
2. **Tauri updater signature** (Ed25519) over the installer, emitted next to it
   as `.sig`. This is the signature format consumed by the Tauri updater; it is
   independent of Authenticode.

Verify on Windows:

```powershell
Get-AuthenticodeSignature "TechVerse Agent_0.2.0_x64-setup.exe" | Format-List
Get-Content "TechVerse Agent_0.2.0_x64-setup.exe.sig" | Select-Object -First 1
```

`Get-AuthenticodeSignature` reports `UnknownError` until the self-signed root is
installed in `Trusted Root Certification Authorities` / `Trusted Publishers`, or
until the build is re-signed with a CA certificate. The signature is present and
the subject is shown even without that trust step.

## Release checklist

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release
node scripts/reset-bench-fixtures.mjs
TV_HOME=.bench-home target/release/tv eval --suite evals/bench-suite.json --json
cd desktop && npm ci && npm run tauri build
```
