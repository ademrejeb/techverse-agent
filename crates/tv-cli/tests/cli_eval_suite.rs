use std::process::Command;

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tv_core::config::{Config, ModelConfig, ProviderConfig};
use tv_core::models::ProviderKind;

async fn mock_model() -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|Json(_body): Json<Value>| async move {
            Json(json!({
                "model": "mock-model",
                "choices": [{"message": {"role": "assistant", "content": "eval ok"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 4, "completion_tokens": 2}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

fn tv(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tv"))
        .env("TV_HOME", home)
        .env_remove("TV_CONFIG")
        .args(args)
        .output()
        .expect("tv should start")
}

#[tokio::test]
async fn eval_suite_scores_a_real_agent_run() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let init = tv(&home, &["init"]);
    assert!(init.status.success());
    let base_url = mock_model().await;
    let config_path = home.join("config.toml");
    let mut config = Config::load(&config_path).unwrap();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: Default::default(),
            organization: None,
            timeout_seconds: 10,
            enabled: true,
        },
    );
    config.models.push(ModelConfig {
        provider: "mock".into(),
        id: "mock-model".into(),
        display_name: "Mock".into(),
        context_window: 32_000,
        max_output_tokens: 1024,
        tools: true,
        ..Default::default()
    });
    config.profiles.get_mut("engineer").unwrap().tools = vec![];
    config.save(&config_path).unwrap();

    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("README.md"), "eval fixture").unwrap();
    let suite = temp.path().join("suite.json");
    std::fs::write(
        &suite,
        serde_json::to_vec(&json!({
            "cases": [{
                "name": "mock-run",
                "task": "return eval ok",
                "workspace": workspace,
                "expect": {"status": "completed", "answer_contains": ["eval ok"], "min_tool_calls": 0}
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let eval_home = home.clone();
    let suite_arg = suite.to_string_lossy().to_string();
    let output = tokio::task::spawn_blocking(move || {
        tv(&eval_home, &["--json", "eval", "--suite", &suite_arg])
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["passed"], 1);
    assert_eq!(report["cases"][0]["passed"], true);
    assert_eq!(report["cases"][0]["answer"], "eval ok");
}
