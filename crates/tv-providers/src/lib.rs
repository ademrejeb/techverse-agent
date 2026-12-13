//! Provider implementations and discovery. The core only knows the `Provider`
//! contract; this crate supplies OpenAI-compatible, Anthropic and Ollama
//! transports plus the preset catalog.

pub mod anthropic;
pub mod catalog;
pub mod ollama;
pub mod openai;
pub mod registry;

pub use catalog::{catalog, find};
pub use registry::{build_provider, config_from_discovered, model_from_config, Registry};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;

    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use serde_json::{json, Value};
    use tv_core::{ChatRequest, Message, Provider};

    use super::openai::OpenAiProvider;

    async fn mock_server() -> SocketAddr {
        let app = Router::new()
            .route("/v1/chat/completions", post(|Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "mock-model");
                assert_eq!(body["messages"][0]["role"], "user");
                Json(json!({
                    "model": "mock-model",
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "I will inspect the file.",
                            "tool_calls": [{
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 7}
                }))
            }))
            .route("/v1/models", get(|| async {
                Json(json!({"data": [{"id": "mock-model"}, {"id": "other-model"}]}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    #[tokio::test]
    async fn openai_chat_parses_tool_calls_and_usage() {
        let addr = mock_server().await;
        let provider = OpenAiProvider::new(
            "mock",
            format!("http://{addr}/v1"),
            Some("test-key".into()),
            BTreeMap::new(),
            None,
            10,
        )
        .unwrap();
        let response = provider
            .chat(ChatRequest {
                model: "mock-model".into(),
                messages: vec![Message::user("hello")],
                tools: vec![],
                temperature: Some(0.0),
                max_tokens: Some(100),
                response_format: None,
                stream: false,
                prompt_cache: false,
            })
            .await
            .unwrap();
        assert_eq!(response.message.content, "I will inspect the file.");
        assert_eq!(response.message.tool_calls.len(), 1);
        assert_eq!(response.message.tool_calls[0].name, "read_file");
        assert_eq!(
            response.message.tool_calls[0].arguments["path"],
            "README.md"
        );
        assert_eq!(response.usage.input_tokens, 12);
        assert_eq!(response.usage.output_tokens, 7);
    }

    #[tokio::test]
    async fn openai_lists_models() {
        let addr = mock_server().await;
        let provider = OpenAiProvider::new(
            "mock",
            format!("http://{addr}/v1"),
            Some("k".into()),
            BTreeMap::new(),
            None,
            10,
        )
        .unwrap();
        let models = provider.list_models().await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].provider, "mock");
    }
}

#[cfg(test)]
mod stream_tests {
    use std::collections::BTreeMap;

    use axum::{
        body::Body,
        http::{header, StatusCode},
        response::Response,
        routing::post,
        Router,
    };
    use tv_core::{ChatRequest, Message, Provider, StreamEvent};

    use super::openai::OpenAiProvider;

    async fn mock_stream() -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let body = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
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
    async fn openai_stream_emits_deltas_and_usage() {
        let base_url = mock_stream().await;
        let provider = OpenAiProvider::new(
            "mock",
            base_url,
            Some("k".into()),
            BTreeMap::new(),
            None,
            10,
        )
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
        let request = ChatRequest {
            model: "mock".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: None,
            response_format: None,
            stream: true,
            prompt_cache: false,
        };
        provider.stream_chat(request, sender).await.unwrap();
        let mut text = String::new();
        let mut usage = None;
        while let Some(event) = receiver.recv().await {
            match event {
                StreamEvent::Delta { content } => text.push_str(&content),
                StreamEvent::Done { usage: value } => usage = Some(value),
                _ => {}
            }
        }
        assert_eq!(text, "Hello world");
        assert_eq!(usage.unwrap().input_tokens, 3);
    }
}

#[cfg(test)]
mod embedding_tests {
    use std::collections::BTreeMap;

    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    use tv_core::Provider;

    use super::openai::OpenAiProvider;

    async fn mock_embeddings() -> String {
        let app = Router::new().route(
            "/v1/embeddings",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "embed-model");
                assert_eq!(body["input"].as_array().unwrap().len(), 2);
                Json(json!({
                    "data": [
                        {"embedding": [1.0, 0.0, 0.5]},
                        {"embedding": [0.0, 1.0, 0.5]}
                    ],
                    "model": "embed-model"
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn openai_embeddings_parse_vectors() {
        let base_url = mock_embeddings().await;
        let provider = OpenAiProvider::new(
            "mock",
            base_url,
            Some("k".into()),
            BTreeMap::new(),
            None,
            10,
        )
        .unwrap();
        let vectors = provider
            .embed("embed-model", &["first".into(), "second".into()])
            .await
            .unwrap();
        assert_eq!(vectors.len(), 2);
        assert_eq!(vectors[0], vec![1.0, 0.0, 0.5]);
        assert_eq!(vectors[1], vec![0.0, 1.0, 0.5]);
    }
}
