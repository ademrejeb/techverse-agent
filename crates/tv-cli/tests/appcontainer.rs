#![cfg(windows)]

use std::process::Command;

#[test]
fn appcontainer_executes_a_command_or_reports_unavailable() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let config =
        "version = 1\ndefault_profile = \"engineer\"\n\n[security]\nsandbox = \"app-container\"\n";
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tv"))
        .args([
            "sandbox-exec",
            "--workspace",
            &workspace.path().to_string_lossy(),
            "--json",
            // By full path: Git Bash puts its own whoami first, which cannot start here.
            r"C:\Windows\System32\whoami.exe",
        ])
        .env("TV_HOME", home.path())
        .output()
        .expect("run tv sandbox-exec");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if text.contains("AppContainer sandbox unavailable") {
        // Older Windows builds without AppContainer support must fail closed.
        assert!(!output.status.success());
        return;
    }
    assert!(output.status.success(), "{text}");
    assert!(text.contains("appcontainer"), "{text}");
}
