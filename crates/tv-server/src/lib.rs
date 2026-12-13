//! Local HTTP API for the VS Code extension and other thin clients. The Rust
//! runtime owns all business logic; this crate only adapts HTTP to it.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;

use tv_core::config::{ApprovalMode, Config};
use tv_core::models::{AgentMode, RunReport};
use tv_core::StreamEvent;
use tv_core::{Paths, TvError, TvResult};
use tv_integrations::Integrations;
use tv_memory::MemoryStore;
use tv_runtime::{AgentRuntime, Approver, AutoApprover, RunOptions, RuntimeOptions};

#[derive(Clone)]
pub struct ServerState {
    pub config: Config,
    pub paths: Paths,
    pub approver: Arc<dyn Approver>,
    pub token: Option<String>,
    pub allow_writes: bool,
}

pub async fn serve(
    config: Config,
    paths: Paths,
    approver: Arc<dyn Approver>,
    allow_writes: bool,
) -> TvResult<()> {
    let token = config
        .server
        .token_env
        .as_ref()
        .and_then(|name| std::env::var(name).ok())
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            // Keep local `tv serve` usable without requiring a shell variable,
            // while still refusing unauthenticated API access. The token is
            // generated once and written with user-only permissions where the
            // platform supports them.
            let token_path = paths.data.join("server.token");
            if let Ok(existing) = std::fs::read_to_string(&token_path) {
                let existing = existing.trim().to_string();
                if !existing.is_empty() {
                    return Some(existing);
                }
            }
            let generated = uuid::Uuid::new_v4().simple().to_string()
                + &uuid::Uuid::new_v4().simple().to_string();
            if std::fs::create_dir_all(&paths.data).is_ok() {
                let _ = write_private(&token_path, &generated);
            }
            println!("generated local API token at {}", token_path.display());
            Some(generated)
        });
    let state = ServerState {
        config: config.clone(),
        paths: paths.clone(),
        approver,
        token,
        allow_writes,
    };
    let app = router(state);
    let address = format!("{}:{}", config.server.bind, config.server.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .map_err(|error| TvError::Config(format!("cannot bind server to {address}: {error}")))?;
    info!("TV agent server listening on http://{address}");
    println!("TechVerse agent API listening on http://{address}");
    axum::serve(listener, app)
        .await
        .map_err(|error| TvError::Config(format!("server failed: {error}")))
}

pub fn router(state: ServerState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/status", get(status))
        .route("/v1/models", get(models))
        .route("/v1/agents", get(agents))
        .route("/v1/runs", get(runs))
        .route("/v1/run", post(run))
        .route("/v1/run/stream", post(run_stream))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .layer(cors_layer())
        .with_state(state)
}

async fn auth(
    State(state): State<ServerState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let Some(expected) = state.token.as_deref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"server token is not configured; refusing API requests"})),
        )
            .into_response();
    };
    let supplied = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-tv-token")
                .and_then(|value| value.to_str().ok())
        });
    if supplied == Some(expected) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":"invalid or missing server token"})),
        )
            .into_response()
    }
}

fn write_private(path: &std::path::Path, value: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(value.as_bytes())?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, value)
    }
}

fn cors_layer() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin: &HeaderValue, _| {
            origin.to_str().is_ok_and(|value| {
                value.starts_with("http://localhost:")
                    || value.starts_with("https://localhost:")
                    || value.starts_with("http://127.0.0.1:")
                    || value.starts_with("https://127.0.0.1:")
                    || value.starts_with("vscode-webview://")
            })
        }))
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("x-tv-token"),
        ])
}

async fn health(State(state): State<ServerState>) -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "name": "techverse-agent",
        "version": tv_core::VERSION,
        "workspace_default": std::env::current_dir().ok(),
        "server": {"bind": state.config.server.bind, "port": state.config.server.port},
    }))
}

async fn status(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let integrations = Integrations::from_config(&state.config.integrations);
    let memory = MemoryStore::open(&state.paths.database).ok();
    Json(json!({
        "version": tv_core::VERSION,
        "default_profile": state.config.default_profile,
        "providers": state.config.providers.iter().map(|(name, provider)| json!({
            "name": name, "kind": provider.kind, "base_url": provider.base_url, "enabled": provider.enabled
        })).collect::<Vec<_>>(),
        "models": state.config.models,
        "integrations": integrations.statuses(),
        "memory": memory.as_ref().and_then(|store| store.count_memories().ok()),
        "runs": memory.as_ref().and_then(|store| store.list_runs(5).ok()).map(|runs| runs.len()),
    }))
}

async fn models(State(state): State<ServerState>) -> Json<serde_json::Value> {
    Json(json!({ "models": state.config.models }))
}

async fn agents(State(state): State<ServerState>) -> Json<serde_json::Value> {
    Json(json!({ "agents": state.config.profiles }))
}

async fn runs(State(state): State<ServerState>) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database).and_then(|store| store.list_runs(20)) {
        Ok(runs) => Json(json!({ "runs": runs })),
        Err(error) => Json(json!({ "runs": [], "error": error.to_string() })),
    }
}

#[derive(Debug, Deserialize)]
pub struct RunRequest {
    pub task: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub mode: Option<AgentMode>,
    #[serde(default)]
    pub workspace: Option<PathBuf>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub resume: Option<String>,
    #[serde(default)]
    pub verification_commands: Vec<String>,
    #[serde(default)]
    pub max_iterations: Option<u32>,
}

async fn run(State(state): State<ServerState>, Json(body): Json<RunRequest>) -> Response {
    match execute_run(state, body).await {
        Ok(report) => Json(report).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn run_stream(State(state): State<ServerState>, Json(body): Json<RunRequest>) -> Response {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<StreamEvent>();
    let (sse_tx, sse_rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    tokio::spawn(async move {
        let task =
            tokio::spawn(async move { execute_run_with_sink(state, body, Some(event_tx)).await });
        while let Some(event) = event_rx.recv().await {
            let payload = serde_json::to_string(&event).unwrap_or_default();
            if sse_tx
                .send(Ok(Event::default().event("stream").data(payload)))
                .is_err()
            {
                break;
            }
        }
        match task.await {
            Ok(Ok(report)) => {
                let payload = serde_json::to_string(&report).unwrap_or_default();
                let _ = sse_tx.send(Ok(Event::default().event("report").data(payload)));
            }
            Ok(Err(error)) => {
                let payload = serde_json::json!({"error": error.to_string()}).to_string();
                let _ = sse_tx.send(Ok(Event::default().event("error").data(payload)));
            }
            Err(error) => {
                let payload =
                    serde_json::json!({"error": format!("run task failed: {error}")}).to_string();
                let _ = sse_tx.send(Ok(Event::default().event("error").data(payload)));
            }
        }
    });
    Sse::new(UnboundedReceiverStream::new(sse_rx))
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

async fn execute_run(state: ServerState, body: RunRequest) -> TvResult<RunReport> {
    execute_run_with_sink(state, body, None).await
}

async fn execute_run_with_sink(
    state: ServerState,
    body: RunRequest,
    stream_sink: Option<tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
) -> TvResult<RunReport> {
    let workspace = body
        .workspace
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut config = state.config.clone();
    if !state.allow_writes {
        if !body.verification_commands.is_empty() {
            return Err(TvError::Policy(
                "verification commands are not accepted by a read-only server".into(),
            ));
        }
        config.security.permission = tv_core::models::PermissionLevel::ReadOnly;
        config.execution.approval = ApprovalMode::Deny;
        // Verification commands are shell execution. A read-only caller must not
        // be able to reach the shell through the verification step.
        config.execution.verification_commands.clear();
    }
    let approver: Arc<dyn Approver> = if state.allow_writes {
        state.approver.clone()
    } else {
        Arc::new(AutoApprover { allow: false })
    };
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: state.paths,
        workspace,
        profile: body
            .profile
            .unwrap_or_else(|| state.config.default_profile.clone()),
        approver,
    })
    .await?;
    let mut options = RunOptions::new(body.task);
    options.mode = body.mode;
    options.session_id = body.session_id;
    options.resume = body.resume;
    options.verification_commands = if state.allow_writes {
        body.verification_commands
    } else {
        Vec::new()
    };
    options.max_iterations = body.max_iterations;
    options.stream_sink = stream_sink;
    runtime.run(options).await
}

#[derive(Debug)]
struct ApiError(TvError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            TvError::NotFound(_) => StatusCode::NOT_FOUND,
            TvError::Policy(_) | TvError::Config(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}

#[derive(Debug, Serialize)]
pub struct ApiInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub endpoints: Vec<&'static str>,
}

pub fn api_info() -> ApiInfo {
    ApiInfo {
        name: "techverse-agent",
        version: tv_core::VERSION,
        endpoints: vec![
            "/health",
            "/v1/status",
            "/v1/models",
            "/v1/agents",
            "/v1/runs",
            "/v1/run",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_is_public() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::default();
        let paths = Paths::for_home(temp.path());
        let state = ServerState {
            config,
            paths,
            approver: Arc::new(AutoApprover { allow: false }),
            token: Some("secret".into()),
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use tower::ServiceExt;

    async fn mock_model() -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|Json(_body): Json<Value>| async move {
                Json(json!({
                    "model": "mock",
                    "choices": [{"message": {"role": "assistant", "content": "api answer"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 2}
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn missing_server_token_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Config::default(),
            paths: Paths::for_home(temp.path()),
            approver: Arc::new(AutoApprover { allow: false }),
            token: None,
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/v1/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn read_only_server_rejects_verification_commands() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Config::default(),
            paths: Paths::for_home(temp.path()),
            approver: Arc::new(AutoApprover { allow: false }),
            token: Some("secret".into()),
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/run")
                    .header("authorization", "Bearer secret")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "task": "say hi",
                            "verification_commands": ["echo should-not-run"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn hostile_cors_origin_is_not_allowed() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Config::default(),
            paths: Paths::for_home(temp.path()),
            approver: Arc::new(AutoApprover { allow: false }),
            token: Some("secret".into()),
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .header("origin", "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get("access-control-allow-origin")
            .is_none());
    }

    #[tokio::test]
    async fn run_endpoint_returns_a_report() {
        let temp = tempfile::tempdir().unwrap();
        let base_url = mock_model().await;
        let mut config = Config::default();
        config.providers.insert(
            "mock".into(),
            tv_core::config::ProviderConfig {
                kind: tv_core::models::ProviderKind::Openai,
                base_url,
                api_key_env: None,
                headers: Default::default(),
                organization: None,
                timeout_seconds: 10,
                enabled: true,
            },
        );
        config.models.push(tv_core::config::ModelConfig {
            provider: "mock".into(),
            id: "mock".into(),
            display_name: "Mock".into(),
            context_window: 32_000,
            max_output_tokens: 1024,
            tools: true,
            ..Default::default()
        });
        let paths = Paths::for_home(temp.path().join("home"));
        paths.ensure().unwrap();
        let state = ServerState {
            config,
            paths,
            approver: Arc::new(AutoApprover { allow: true }),
            token: Some("secret".into()),
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/run")
                    .header("authorization", "Bearer secret")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"task":"say hi"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["status"], "completed");
        assert_eq!(report["answer"], "api answer");
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request, StatusCode};
    use axum::response::Response;
    use axum::routing::post;
    use axum::Router;
    use tower::ServiceExt;

    async fn mock_stream() -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let body = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\" stream\"}}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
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
    async fn stream_endpoint_emits_deltas_and_report() {
        let temp = tempfile::tempdir().unwrap();
        let base_url = mock_stream().await;
        let mut config = Config::default();
        config.providers.insert(
            "mock".into(),
            tv_core::config::ProviderConfig {
                kind: tv_core::models::ProviderKind::Openai,
                base_url,
                api_key_env: None,
                headers: Default::default(),
                organization: None,
                timeout_seconds: 10,
                enabled: true,
            },
        );
        config.models.push(tv_core::config::ModelConfig {
            provider: "mock".into(),
            id: "mock".into(),
            display_name: "Mock".into(),
            context_window: 32_000,
            max_output_tokens: 1024,
            tools: true,
            ..Default::default()
        });
        let paths = Paths::for_home(temp.path().join("home"));
        paths.ensure().unwrap();
        let state = ServerState {
            config,
            paths,
            approver: Arc::new(AutoApprover { allow: false }),
            token: Some("secret".into()),
            allow_writes: false,
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/run/stream")
                    .header("authorization", "Bearer secret")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"task":"stream"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("Hello stream"), "{body}");
        assert!(body.contains("event: report"), "{body}");
        assert!(body.contains("completed"), "{body}");
    }
}
