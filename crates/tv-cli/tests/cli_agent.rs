use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tv_core::config::{Config, ModelConfig, ProviderConfig};
use tv_core::models::ProviderKind;

async fn mock_model() -> String {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "model": "mock-model",
                    "choices": [{"message": {"role": "assistant", "content": "mock answer"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn cli_run_uses_configured_provider_and_json_report() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let init = Command::new(env!("CARGO_BIN_EXE_tv"))
        .env("TV_HOME", &home)
        .env_remove("TV_CONFIG")
        .arg("init")
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );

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
        context_window: 32000,
        max_output_tokens: 1024,
        tools: true,
        ..Default::default()
    });
    config.save(&config_path).unwrap();

    let run_home = home.clone();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_tv"))
            .env("TV_HOME", &run_home)
            .env_remove("TV_CONFIG")
            .args(["--json", "run", "--yes", "say hello"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "completed");
    assert_eq!(report["answer"], "mock answer");
    assert_eq!(report["provider"], "mock");
    assert_eq!(report["usage"]["input_tokens"], 10);
}

async fn mock_stream_model() -> String {
    use axum::body::Body;
    use axum::http::{header, StatusCode};
    use axum::response::Response;
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"streamed\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\" cli\"}}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            );
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn cli_stream_prints_model_deltas() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let init = Command::new(env!("CARGO_BIN_EXE_tv"))
        .env("TV_HOME", &home)
        .env_remove("TV_CONFIG")
        .arg("init")
        .output()
        .unwrap();
    assert!(init.status.success());
    let base_url = mock_stream_model().await;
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
    let run_home = home.clone();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_tv"))
            .env("TV_HOME", &run_home)
            .env_remove("TV_CONFIG")
            .args(["run", "--stream", "--yes", "say hello"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("streamed cli"), "stdout: {stdout}");
    assert!(stdout.contains("status: completed"), "stdout: {stdout}");
}
