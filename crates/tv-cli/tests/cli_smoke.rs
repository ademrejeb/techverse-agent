use std::process::Command;

fn tv(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tv"))
        .env("TV_HOME", home)
        .env_remove("TV_CONFIG")
        .args(args)
        .output()
        .expect("tv should start")
}

#[test]
fn init_config_and_memory_work_without_network() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");

    let init = tv(&home, &["init"]);
    assert!(
        init.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    assert!(home.join("config.toml").exists());

    let doctor = tv(&home, &["doctor"]);
    assert!(
        doctor.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );

    let set = tv(&home, &["config", "set", "context.max_context", "16000"]);
    assert!(
        set.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&set.stderr)
    );

    let path_set = tv(
        &home,
        &[
            "config",
            "set",
            "integrations.vaulta.command",
            "C:\\tools\\vaulta.exe",
        ],
    );
    assert!(
        path_set.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&path_set.stderr)
    );

    let show = tv(&home, &["--json", "config", "show"]);
    assert!(
        show.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&show.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(value["context"]["max_context"], 16000);
    assert_eq!(
        value["integrations"]["vaulta"]["command"],
        "C:\\tools\\vaulta.exe"
    );

    let add = tv(
        &home,
        &[
            "memory",
            "add",
            "Prefer focused tests",
            "--kind",
            "decision",
            "--project",
            "demo",
        ],
    );
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let search = tv(
        &home,
        &["--json", "memory", "search", "focused", "--project", "demo"],
    );
    assert!(
        search.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&search.stderr)
    );
    let records: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);

    let skill_source =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills/rust-verification");
    let install = tv(&home, &["skill", "install", skill_source.to_str().unwrap()]);
    assert!(
        install.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&install.stderr)
    );
    let list = tv(&home, &["--json", "skill", "list"]);
    let skills: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert!(skills
        .as_array()
        .unwrap()
        .iter()
        .any(|skill| skill["name"] == "rust-verification"));
}
