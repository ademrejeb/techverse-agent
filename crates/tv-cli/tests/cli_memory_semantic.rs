use std::process::Command;

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use tv_core::config::{Config, ProviderConfig};
use tv_core::models::ProviderKind;

async fn mock_embeddings() -> String {
    let app = Router::new().route(
        "/v1/embeddings",
        post(|Json(_body): Json<Value>| async move {
            Json(json!({
                "data": [
                    {"embedding": [1.0, 0.0, 0.0]},
                    {"embedding": [1.0, 0.0, 0.0]}
                ],
                "model": "embed-small"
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
async fn semantic_memory_add_and_search_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let init = tv(&home, &["init"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let base_url = mock_embeddings().await;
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
    config.memory.embedding_provider = Some("mock".into());
    config.memory.embedding_model = Some("embed-small".into());
    config.memory.embedding_min_score = 0.5;
    config.save(&config_path).unwrap();

    let add_home = home.clone();
    let add = tokio::task::spawn_blocking(move || {
        tv(
            &add_home,
            &[
                "memory",
                "add",
                "Use WAL for durable local state",
                "--project",
                "demo",
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    let search_home = home.clone();
    let search = tokio::task::spawn_blocking(move || {
        tv(
            &search_home,
            &[
                "--json",
                "memory",
                "search",
                "durability",
                "--project",
                "demo",
                "--semantic",
            ],
        )
    })
    .await
    .unwrap();
    assert!(
        search.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&search.stderr)
    );
    let records: Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert!(records[0]["content"].as_str().unwrap().contains("WAL"));

    let add_plain_home = home.clone();
    let add_plain = tokio::task::spawn_blocking(move || {
        tv(
            &add_plain_home,
            &[
                "memory",
                "add",
                "Avoid speculative indexes",
                "--project",
                "demo",
                "--no-embed",
            ],
        )
    })
    .await
    .unwrap();
    assert!(add_plain.status.success());
    let embed_home = home.clone();
    let embed =
        tokio::task::spawn_blocking(move || tv(&embed_home, &["--json", "memory", "embed"]))
            .await
            .unwrap();
    assert!(
        embed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&embed.stderr)
    );
    let embed: Value = serde_json::from_slice(&embed.stdout).unwrap();
    assert_eq!(embed["embedded"], 2);
}
