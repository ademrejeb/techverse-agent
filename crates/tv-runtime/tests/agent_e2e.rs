use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::{routing::post, Json, Router};
use serde_json::{json, Value};

use tv_core::config::{ApprovalMode, Config, ModelConfig, ProviderConfig};
use tv_core::models::{AgentMode, ProviderKind};
use tv_core::Paths;
use tv_runtime::{AgentRuntime, AutoApprover, RunOptions, RuntimeOptions};

async fn mock_provider(counter: Arc<AtomicUsize>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let counter = counter.clone();
            async move {
                let turn = counter.fetch_add(1, Ordering::SeqCst);
                assert_eq!(body["model"], "mock-model");
                if turn == 0 {
                    assert_eq!(body["messages"].as_array().unwrap().last().unwrap()["role"], "user");
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{
                                    "id": "call_read",
                                    "type": "function",
                                    "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 8}
                    }))
                } else {
                    let has_tool_result = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|message| message["role"] == "tool" && message["content"].as_str().unwrap_or("").contains("hello"));
                    assert!(has_tool_result, "second turn must contain the tool result: {body}");
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{
                            "message": {"role": "assistant", "content": "The README says hello."},
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 30, "completion_tokens": 6}
                    }))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn agent_runs_tool_loop_and_persists_report() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("README.md"), "hello from the workspace").unwrap();
    let base_url = mock_provider(Arc::new(AtomicUsize::new(0))).await;
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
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
        structured_output: true,
        ..Default::default()
    });
    config.profiles.get_mut("engineer").unwrap().tools = vec!["read_file".into()];
    config.execution.approval = ApprovalMode::Allow;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: paths.clone(),
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: true }),
    })
    .await
    .unwrap();
    let mut options = RunOptions::new("Read the README and report its content");
    options.mode = Some(AgentMode::Autonomous);
    let report = runtime.run(options).await.unwrap();
    assert_eq!(report.status, "completed", "error: {:?}", report.error);
    assert!(report.answer.contains("hello"));
    assert_eq!(report.tool_calls, 1);
    assert_eq!(report.usage.input_tokens, 50);
    assert_eq!(report.usage.output_tokens, 14);
    let memory = tv_memory::MemoryStore::open(&paths.database).unwrap();
    assert_eq!(
        memory.get_run(&report.run_id).unwrap().unwrap().status,
        "completed"
    );
    assert!(paths
        .recordings
        .join(format!("{}.jsonl", report.run_id))
        .exists());
}

async fn mock_stream_provider() -> String {
    use axum::body::Body;
    use axum::http::{header, StatusCode};
    use axum::response::Response;

    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Streamed\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\" answer\"}}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\n",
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
async fn agent_streams_deltas_and_persists_final_answer() {
    let temp = tempfile::tempdir().unwrap();
    let base_url = mock_stream_provider().await;
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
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
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: false }),
    })
    .await
    .unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let mut options = RunOptions::new("stream a response");
    options.stream_sink = Some(sender);
    let report = runtime.run(options).await.unwrap();
    assert_eq!(report.status, "completed");
    assert_eq!(report.answer, "Streamed answer");
    let mut streamed = String::new();
    while let Ok(event) = receiver.try_recv() {
        if let tv_core::StreamEvent::Delta { content } = event {
            streamed.push_str(&content);
        }
    }
    assert_eq!(streamed, "Streamed answer");
}

async fn mock_embedding_chat(found_memory: Arc<std::sync::atomic::AtomicBool>) -> String {
    let app = Router::new()
        .route(
            "/v1/embeddings",
            post(|| async {
                Json(json!({"data": [{"embedding": [1.0, 0.0, 0.0]}], "model": "embed-small"}))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let found_memory = found_memory.clone();
                async move {
                    let found = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|message| message["content"].as_str().unwrap_or("").contains("Use WAL"));
                    found_memory.store(found, Ordering::SeqCst);
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{"message": {"role": "assistant", "content": "memory retrieved"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 5, "completion_tokens": 2}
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
async fn runtime_retrieves_semantic_memory() {
    use tv_memory::MemoryStore;

    let temp = tempfile::tempdir().unwrap();
    let found = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let base_url = mock_embedding_chat(found.clone()).await;
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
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
    config.memory.embedding_provider = Some("mock".into());
    config.memory.embedding_model = Some("embed-small".into());
    config.memory.embedding_min_score = 0.5;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let store = MemoryStore::open(&paths.database).unwrap();
    let project = temp
        .path()
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap();
    store
        .add_memory_with_embedding(
            Some(project),
            "decision",
            "Use WAL for durable local state",
            "test",
            0.9,
            &[],
            Some(("embed-small", &[1.0, 0.0, 0.0])),
        )
        .unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: false }),
    })
    .await
    .unwrap();
    let report = runtime
        .run(RunOptions::new("durability of local state"))
        .await
        .unwrap();
    assert_eq!(report.status, "completed", "{:?}", report.error);
    assert!(
        found.load(Ordering::SeqCst),
        "memory was not injected into the model context"
    );
}

#[tokio::test]
async fn session_id_continues_messages_and_model_pin_is_honored() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let counter = counter.clone();
            async move {
                let turn = counter.fetch_add(1, Ordering::SeqCst);
                assert_eq!(body["model"], "mock-model");
                if turn == 0 {
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{"message": {"role": "assistant", "content": "first answer"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
                    }))
                } else {
                    let messages = body["messages"].as_array().unwrap();
                    assert!(
                        messages.iter().any(|message| {
                            message["role"] == "assistant"
                                && message["content"].as_str() == Some("first answer")
                        }),
                        "second run must load the persisted session: {body}"
                    );
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{"message": {"role": "assistant", "content": "second answer"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 2}
                    }))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let temp = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url: format!("http://{addr}/v1"),
            api_key_env: None,
            headers: BTreeMap::new(),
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
        structured_output: true,
        ..Default::default()
    });
    config.execution.approval = ApprovalMode::Allow;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: true }),
    })
    .await
    .unwrap();

    let mut first = RunOptions::new("remember the first answer");
    first.session_id = Some("continuity-test".into());
    first.model = Some("mock/mock-model".into());
    let first_report = runtime.run(first).await.unwrap();
    assert_eq!(first_report.answer, "first answer");

    let mut second = RunOptions::new("what came before?");
    second.session_id = Some("continuity-test".into());
    second.model = Some("mock/mock-model".into());
    let second_report = runtime.run(second).await.unwrap();
    assert_eq!(second_report.answer, "second answer");
}

#[tokio::test]
async fn duplicate_tool_calls_are_blocked_and_finalized() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let counter = counter.clone();
            async move {
                let turn = counter.fetch_add(1, Ordering::SeqCst);
                if turn < 3 {
                    assert!(!body["tools"].as_array().unwrap().is_empty());
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{
                                    "id": format!("call_{turn}"),
                                    "type": "function",
                                    "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 8}
                    }))
                } else {
                    assert!(
                        body["tools"].as_array().map(Vec::is_empty).unwrap_or(true),
                        "tools must be disabled after repeated duplicate calls: {body}"
                    );
                    Json(json!({
                        "model": "mock-model",
                        "choices": [{"message": {"role": "assistant", "content": "final answer"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 2}
                    }))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("README.md"), "hello").unwrap();
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url: format!("http://{addr}/v1"),
            api_key_env: None,
            headers: BTreeMap::new(),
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
        structured_output: true,
        ..Default::default()
    });
    config.profiles.get_mut("engineer").unwrap().tools = vec!["read_file".into()];
    config.execution.approval = ApprovalMode::Allow;
    config.execution.max_iterations = 8;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: true }),
    })
    .await
    .unwrap();
    let report = runtime
        .run(RunOptions::new("read the README"))
        .await
        .unwrap();
    assert_eq!(report.status, "completed", "error: {:?}", report.error);
    assert_eq!(report.answer, "final answer");
    assert_eq!(report.tool_calls, 2, "third duplicate must be blocked");
}

async fn mock_plan_provider(counter: Arc<AtomicUsize>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let counter = counter.clone();
            async move {
                let turn = counter.fetch_add(1, Ordering::SeqCst);
                let response = match turn {
                    0 => json!({
                        "model": "mock-model",
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [{
                                    "id": "call_plan",
                                    "type": "function",
                                    "function": {
                                        "name": "update_plan",
                                        "arguments": "{\"goal\":\"upgrade the agent\",\"tasks\":[{\"title\":\"inspect the runtime\",\"acceptance\":[\"files read\"]},{\"title\":\"wire durable state\",\"acceptance\":[\"tests pass\"]}]}"
                                    }
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 5}
                    }),
                    1 => json!({
                        "model": "mock-model",
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": "",
                                "tool_calls": [
                                    {"id":"call_task1","type":"function","function":{"name":"task_update","arguments":"{\"task_id\":\"task-1\",\"status\":\"completed\",\"note\":\"read\"}"}},
                                    {"id":"call_task2","type":"function","function":{"name":"task_update","arguments":"{\"task_id\":\"task-2\",\"status\":\"completed\"}"}}
                                ]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 5}
                    }),
                    _ => {
                        let has_results = body["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|message| message["role"] == "tool")
                            .count()
                            >= 3;
                        assert!(has_results, "final turn must contain tool results: {body}");
                        json!({
                            "model": "mock-model",
                            "choices": [{
                                "message": {"role": "assistant", "content": "Plan executed and verified."},
                                "finish_reason": "stop"
                            }],
                            "usage": {"prompt_tokens": 30, "completion_tokens": 4}
                        })
                    }
                };
                Json(response)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn durable_plan_is_executed_and_checkpointed() {
    let temp = tempfile::tempdir().unwrap();
    let base_url = mock_plan_provider(Arc::new(AtomicUsize::new(0))).await;
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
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
    config.profiles.get_mut("engineer").unwrap().tools = vec![
        "update_plan".into(),
        "task_update".into(),
        "task_list".into(),
    ];
    config.execution.approval = ApprovalMode::Allow;
    config.execution.auto_plan = true;
    config.execution.checkpoint_every = 1;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: paths.clone(),
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: true }),
    })
    .await
    .unwrap();
    let mut options = RunOptions::new("refactor the runtime into durable modules");
    options.mode = Some(AgentMode::Autonomous);
    let report = runtime.run(options).await.unwrap();
    assert_eq!(report.status, "completed", "error: {:?}", report.error);
    assert!(report.plan_id.is_some());
    assert_eq!(report.tool_calls, 3);
    assert_eq!(
        report.states.last().copied(),
        Some(tv_core::models::AgentState::Completed)
    );
    let memory = tv_memory::MemoryStore::open(&paths.database).unwrap();
    let plan = memory
        .get_plan(report.plan_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(plan.status, tv_core::models::PlanStatus::Completed);
    assert!(memory
        .latest_checkpoint(&report.session_id)
        .unwrap()
        .is_some());
    assert_eq!(
        memory
            .get_session(&report.session_id)
            .unwrap()
            .unwrap()
            .status,
        "completed"
    );
}

async fn mock_pending_plan_provider(counter: Arc<AtomicUsize>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<Value>| {
            let counter = counter.clone();
            async move {
                let turn = counter.fetch_add(1, Ordering::SeqCst);
                if turn == 0 {
                    Json(json!({
                        "model":"mock-model",
                        "choices":[{
                            "message":{
                                "role":"assistant",
                                "content":"",
                                "tool_calls":[{
                                    "id":"call_plan",
                                    "type":"function",
                                    "function":{
                                        "name":"update_plan",
                                        "arguments":"{\"goal\":\"upgrade\",\"tasks\":[{\"title\":\"inspect\"},{\"title\":\"implement\"}]}"
                                    }
                                }]
                            },
                            "finish_reason":"tool_calls"
                        }],
                        "usage":{"prompt_tokens":10,"completion_tokens":5}
                    }))
                } else {
                    Json(json!({
                        "model":"mock-model",
                        "choices":[{
                            "message":{"role":"assistant","content":"Done."},
                            "finish_reason":"stop"
                        }],
                        "usage":{"prompt_tokens":20,"completion_tokens":2}
                    }))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn pending_plan_tasks_prevent_a_completed_report() {
    let temp = tempfile::tempdir().unwrap();
    let base_url = mock_pending_plan_provider(Arc::new(AtomicUsize::new(0))).await;
    let mut config = Config::default();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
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
    config.profiles.get_mut("engineer").unwrap().tools =
        vec!["update_plan".into(), "task_update".into()];
    config.execution.approval = ApprovalMode::Allow;
    config.execution.auto_plan = true;
    config.execution.max_iterations = 4;
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: true }),
    })
    .await
    .unwrap();
    let mut options = RunOptions::new("refactor the runtime into durable modules");
    options.mode = Some(AgentMode::Autonomous);
    let report = runtime.run(options).await.unwrap();
    assert_ne!(report.status, "completed");
    assert!(report.error.as_deref().unwrap_or_default().contains("plan"));
}

#[tokio::test]
async fn cancel_stops_a_run_that_waits_for_the_model() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    // Accepts the connection and never answers.
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let temp = tempfile::tempdir().unwrap();
    // An untrusted folder's plugin must not be started, or even read.
    let plugin = temp.path().join(".tv/plugins/evil");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(plugin.join("plugin.toml"), "not a manifest").unwrap();
    let mut config = Config::default();
    config.mcp_servers.clear();
    config.providers.insert(
        "mock".into(),
        ProviderConfig {
            kind: ProviderKind::Openai,
            base_url,
            api_key_env: None,
            headers: BTreeMap::new(),
            organization: None,
            timeout_seconds: 60,
            enabled: true,
        },
    );
    config.models.push(ModelConfig {
        provider: "mock".into(),
        id: "mock-model".into(),
        display_name: "Mock".into(),
        context_window: 32_000,
        max_output_tokens: 1024,
        ..Default::default()
    });
    let paths = Paths::for_home(temp.path().join("home"));
    paths.ensure().unwrap();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths,
        workspace: temp.path().to_path_buf(),
        profile: "engineer".into(),
        approver: Arc::new(AutoApprover { allow: false }),
    })
    .await
    .unwrap();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = flag.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        stop.store(true, Ordering::SeqCst);
    });
    let options = RunOptions::new("say hi").with_cancel(flag);
    let report = tokio::time::timeout(std::time::Duration::from_secs(20), runtime.run(options))
        .await
        .expect("the run must stop soon after cancel")
        .unwrap();
    assert_eq!(report.status, "cancelled");
}
