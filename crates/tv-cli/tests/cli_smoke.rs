use std::process::Command;

fn tv(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tv"))
        .env("TV_HOME", home)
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

    let show = tv(&home, &["--json", "config", "show"]);
    assert!(
        show.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&show.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(value["context"]["max_context"], 16000);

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
}
