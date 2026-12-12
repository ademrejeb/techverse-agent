---
name: rust-verification
description: Verify Rust changes with the narrowest relevant tests, formatting and clippy before claiming completion.
tags: [rust, testing, verification]
---

# Rust verification

1. Read the manifest and existing test layout before adding commands.
2. Run the narrowest test that exercises the change.
3. For a behavior change, run the tests of the changed function and its callers.
4. Run `cargo fmt --check` and `cargo clippy --workspace --all-targets --all-features` when the change affects compilation or public APIs.
5. Report the exact command, exit code and result. Never claim a test passed without a tool result.
6. If a check cannot run, state why and what remains unverified.
