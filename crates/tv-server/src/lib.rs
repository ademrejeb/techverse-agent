//! Local HTTP API for the VS Code extension and other thin clients. The Rust
//! runtime owns all business logic; this crate only adapts HTTP to it.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    extract::{Path as AxumPath, Query, State},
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

use tv_core::config::{ApprovalMode, Config, ModelConfig, ProviderConfig};
use tv_core::credentials::CredentialStore;
use tv_core::models::{AgentMode, AgentRole, ProviderKind, RunReport};
use tv_core::StreamEvent;
use tv_core::{Paths, TvError, TvResult};
use tv_integrations::Integrations;
use tv_memory::MemoryStore;
use tv_providers::Registry;
use tv_runtime::{
    AgentRuntime, ApprovalRequest, Approver, AutoApprover, RunOptions, RuntimeOptions,
    SkillRegistry, SubagentFactory, SubagentRequest, ToolRegistry,
};

#[derive(Clone)]
pub struct ServerState {
    pub config: Arc<tokio::sync::RwLock<Config>>,
    pub config_path: PathBuf,
    pub paths: Paths,
    pub token: Option<String>,
    pub allow_writes: bool,
    pub approvals: ApprovalBroker,
}

#[derive(Clone, Default)]
pub struct ApprovalBroker {
    pending: Arc<tokio::sync::Mutex<BTreeMap<String, PendingApproval>>>,
}

struct PendingApproval {
    request: ApprovalRequest,
    reply: tokio::sync::oneshot::Sender<bool>,
    created_at: Instant,
}

#[derive(Debug, Serialize)]
pub struct ApprovalView {
    pub id: String,
    pub request: ApprovalRequest,
    pub age_seconds: u64,
}

impl ApprovalBroker {
    pub async fn request(&self, request: ApprovalRequest, timeout: Duration) -> bool {
        let id = uuid::Uuid::new_v4().to_string();
        let (reply, wait) = tokio::sync::oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            pending.insert(
                id.clone(),
                PendingApproval {
                    request,
                    reply,
                    created_at: Instant::now(),
                },
            );
        }
        let decided = tokio::time::timeout(timeout, wait)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false);
        self.pending.lock().await.remove(&id);
        decided
    }

    pub async fn list(&self) -> Vec<ApprovalView> {
        self.pending
            .lock()
            .await
            .iter()
            // A cancelled run leaves its request behind with nobody waiting.
            .filter(|(_, pending)| !pending.reply.is_closed())
            .map(|(id, pending)| ApprovalView {
                id: id.clone(),
                request: pending.request.clone(),
                age_seconds: pending.created_at.elapsed().as_secs(),
            })
            .collect()
    }

    pub async fn resolve(&self, id: &str, approved: bool) -> bool {
        let pending = self.pending.lock().await.remove(id);
        match pending {
            Some(pending) => pending.reply.send(approved).is_ok(),
            None => false,
        }
    }
}

pub struct ApiApprover {
    broker: ApprovalBroker,
    timeout: Duration,
}

impl ApiApprover {
    pub fn new(broker: ApprovalBroker, timeout: Duration) -> Self {
        Self { broker, timeout }
    }
}

#[async_trait::async_trait]
impl Approver for ApiApprover {
    async fn approve(&self, request: &ApprovalRequest) -> TvResult<bool> {
        Ok(self.broker.request(request.clone(), self.timeout).await)
    }
}

pub async fn serve(
    config: Config,
    config_path: PathBuf,
    paths: Paths,
    allow_writes: bool,
) -> TvResult<()> {
    if !is_local_host(&config.server.bind) && config.server.allowed_hosts.is_empty() {
        return Err(TvError::Config(format!(
            "server.bind = `{}` opens the API to your network. Use 127.0.0.1, or list who may connect in server.allowed_hosts",
            config.server.bind
        )));
    }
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
    if token.as_deref().is_some_and(|token| token.len() < 24) {
        return Err(TvError::Config(
            "the server token is too short; use at least 24 random characters".into(),
        ));
    }
    if let Ok(store) = MemoryStore::open(&paths.database) {
        let _ = store.recover_interrupted_sessions(300);
    }
    let state = ServerState {
        config: Arc::new(tokio::sync::RwLock::new(config.clone())),
        config_path,
        paths: paths.clone(),
        token,
        allow_writes,
        approvals: ApprovalBroker::default(),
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
        .route("/v1/agents/{name}/model", post(set_profile_model))
        .route("/v1/roles", get(roles))
        .route("/v1/roles/{role}", post(set_role))
        .route("/v1/providers", get(providers).post(save_provider))
        .route("/v1/models/discover", post(discover_models))
        .route("/v1/runs", get(runs))
        .route("/v1/metrics", get(metrics))
        .route("/v1/sessions", get(sessions))
        .route("/v1/sessions/{id}", get(session))
        .route("/v1/diff", get(diff))
        .route("/v1/plans", get(plans))
        .route("/v1/plans/{id}", get(plan))
        .route("/v1/checkpoints/{session}", get(checkpoints))
        .route("/v1/tools", get(tools))
        .route("/v1/approvals", get(approvals))
        .route("/v1/approvals/{id}", post(resolve_approval))
        .route("/v1/changes", get(changes))
        .route("/v1/undo", post(undo))
        .route("/v1/replay", get(replay_recordings))
        .route("/v1/replay/{run_id}", get(replay_events))
        .route("/v1/skills", get(skills))
        .route("/v1/memory", get(memory))
        .route("/v1/mcp", get(mcp_servers))
        .route("/v1/agents/delegate", post(delegate))
        .route("/v1/run", post(run))
        .route("/v1/run/stream", post(run_stream))
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .layer(middleware::from_fn(rate_limit))
        .layer(middleware::from_fn_with_state(state.clone(), host_guard))
        .layer(cors_layer())
        .with_state(state)
}

struct RateWindow {
    started: std::time::Instant,
    count: u32,
}

static RATE: std::sync::OnceLock<std::sync::Mutex<RateWindow>> = std::sync::OnceLock::new();

/// Process-wide loopback rate limit. The API is single-user by default; this
/// stops an accidental runaway client from flooding the runtime.
const RATE_LIMIT_PER_MINUTE: u32 = 240;

fn allow_request() -> bool {
    let limiter = RATE.get_or_init(|| {
        std::sync::Mutex::new(RateWindow {
            started: std::time::Instant::now(),
            count: 0,
        })
    });
    let mut window = match limiter.lock() {
        Ok(window) => window,
        Err(_) => return false,
    };
    if window.started.elapsed() >= std::time::Duration::from_secs(60) {
        window.started = std::time::Instant::now();
        window.count = 0;
    }
    window.count = window.count.saturating_add(1);
    window.count <= RATE_LIMIT_PER_MINUTE
}

async fn rate_limit(request: axum::extract::Request, next: Next) -> Response {
    if request.uri().path() == "/health" || allow_request() {
        next.run(request).await
    } else {
        (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":"rate limit exceeded; retry after 60 seconds"})),
        )
            .into_response()
    }
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

/// Host name without its port, keeping IPv6 brackets.
fn host_name(value: &str) -> &str {
    if value.starts_with('[') {
        return value.split_inclusive(']').next().unwrap_or(value);
    }
    value.split(':').next().unwrap_or(value)
}

/// This API runs commands, so by default only this computer may talk to it. A
/// tunnel or a web page using DNS rebinding arrives on loopback too: the first
/// adds forwarding headers, the second carries its own host name.
async fn host_guard(
    State(state): State<ServerState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    let forwarded = ["x-forwarded-for", "x-forwarded-host", "forwarded"]
        .iter()
        .any(|name| headers.contains_key(*name));
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(host_name)
        .unwrap_or("");
    if is_local_host(host) && !forwarded {
        return next.run(request).await;
    }
    let allowed = state
        .config
        .read()
        .await
        .server
        .allowed_hosts
        .iter()
        .any(|item| item.eq_ignore_ascii_case(host));
    let path = request.uri().path();
    let changes_settings =
        request.method() == Method::POST && !matches!(path, "/v1/run" | "/v1/run/stream");
    let error = if !allowed {
        "this API only answers requests from its own computer"
    } else if changes_settings && !state.allow_writes {
        "settings can only be changed from the computer running the API"
    } else {
        return next.run(request).await;
    };
    (StatusCode::FORBIDDEN, Json(json!({"error": error}))).into_response()
}

/// Compare without stopping at the first difference.
fn same_token(supplied: &str, expected: &str) -> bool {
    supplied.len() == expected.len()
        && supplied
            .bytes()
            .zip(expected.bytes())
            .fold(0, |diff, (left, right)| diff | (left ^ right))
            == 0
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
    if supplied.is_some_and(|supplied| same_token(supplied, expected)) {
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
                    // The desktop app's own pages: Windows, then macOS and Linux.
                    || matches!(value, "http://tauri.localhost" | "tauri://localhost")
            })
        }))
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("x-tv-token"),
        ])
}

// Answers without a token, so it says nothing about this computer.
async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "name": "techverse-agent",
        "version": tv_core::VERSION,
    }))
}

async fn status(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await.clone();
    let integrations = Integrations::from_config(&config.integrations);
    let memory = MemoryStore::open(&state.paths.database).ok();
    Json(json!({
        "version": tv_core::VERSION,
        "default_profile": config.default_profile,
        "allow_writes": state.allow_writes,
        "providers": config.providers.iter().map(|(name, provider)| json!({
            "name": name,
            "kind": provider.kind,
            "base_url": provider.base_url,
            "enabled": provider.enabled,
            "api_key_env": provider.api_key_env,
            "key_present": provider.api_key_env.as_deref().map(|env| std::env::var(env).map(|value| !value.trim().is_empty()).unwrap_or(false)),
            "model_count": config.models.iter().filter(|model| model.provider == *name).count(),
        })).collect::<Vec<_>>(),
        "models": config.models,
        "roles": config.roles,
        "integrations": integrations.statuses(),
        "memory": memory.as_ref().and_then(|store| store.count_memories().ok()),
        "runs": memory.as_ref().and_then(|store| store.list_runs(5).ok()).map(|runs| runs.len()),
        "pending_approvals": state.approvals.list().await.len(),
    }))
}

async fn models(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await;
    Json(json!({ "models": config.models }))
}

async fn agents(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await;
    Json(json!({
        "agents": config.profiles,
        "default_profile": config.default_profile,
        "roles": config.roles,
    }))
}

async fn runs(State(state): State<ServerState>) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database).and_then(|store| store.list_runs(20)) {
        Ok(runs) => Json(json!({ "runs": runs })),
        Err(error) => Json(json!({ "runs": [], "error": error.to_string() })),
    }
}

async fn session(State(state): State<ServerState>, AxumPath(id): AxumPath<String>) -> Response {
    match MemoryStore::open(&state.paths.database).and_then(|store| store.get_session(&id)) {
        Ok(Some(session)) => Json(session).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"session not found"})),
        )
            .into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn diff(Query(query): Query<ListQuery>) -> Response {
    let workspace = query
        .workspace
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut command = tokio::process::Command::new("git");
    command.args(["-c", "core.fsmonitor=false", "diff"]);
    command.args(["--no-ext-diff", "--no-textconv"]);
    if let Some(base) = query
        .query
        .as_deref()
        .filter(|base| !base.trim().is_empty())
    {
        if base.starts_with('-') || base.contains(char::is_whitespace) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"base must be a revision"})),
            )
                .into_response();
        }
        command.arg(format!("{base}...HEAD"));
    }
    match command.current_dir(&workspace).output().await {
        Ok(output) if output.status.success() => Json(json!({
            "workspace": workspace,
            "diff": String::from_utf8_lossy(&output.stdout),
        }))
        .into_response(),
        Ok(output) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": String::from_utf8_lossy(&output.stderr)})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!("git unavailable: {error}")})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

async fn metrics(State(state): State<ServerState>) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database) {
        Ok(store) => Json(json!({
            "summary": store.usage_summary().ok(),
            "models": store.usage_by_model().ok(),
            "schema_version": store.schema_version().ok(),
        })),
        Err(error) => Json(json!({"error": error.to_string()})),
    }
}

async fn sessions(
    State(state): State<ServerState>,
    Query(query): Query<ListQuery>,
) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database) {
        Ok(store) => {
            let result = match query
                .query
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                Some(text) => store.search_sessions(text, query.limit.unwrap_or(20)),
                None => store.list_sessions(query.limit.unwrap_or(20)),
            };
            match result {
                Ok(sessions) => Json(json!({"sessions": sessions})),
                Err(error) => Json(json!({"sessions": [], "error": error.to_string()})),
            }
        }
        Err(error) => Json(json!({"sessions": [], "error": error.to_string()})),
    }
}

async fn plans(
    State(state): State<ServerState>,
    Query(query): Query<ListQuery>,
) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database)
        .and_then(|store| store.list_plans(query.workspace.as_deref(), query.limit.unwrap_or(20)))
    {
        Ok(plans) => Json(json!({"plans": plans})),
        Err(error) => Json(json!({"plans": [], "error": error.to_string()})),
    }
}

async fn plan(State(state): State<ServerState>, AxumPath(id): AxumPath<String>) -> Response {
    match MemoryStore::open(&state.paths.database).and_then(|store| store.get_plan(&id)) {
        Ok(Some(plan)) => Json(plan).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"plan not found"})),
        )
            .into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn checkpoints(
    State(state): State<ServerState>,
    AxumPath(session): AxumPath<String>,
    Query(query): Query<ListQuery>,
) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database)
        .and_then(|store| store.list_checkpoints(&session, query.limit.unwrap_or(20)))
    {
        Ok(checkpoints) => Json(json!({"checkpoints": checkpoints})),
        Err(error) => Json(json!({"checkpoints": [], "error": error.to_string()})),
    }
}

async fn approvals(State(state): State<ServerState>) -> Json<serde_json::Value> {
    Json(json!({"approvals": state.approvals.list().await}))
}

#[derive(Debug, Deserialize)]
pub struct ApprovalDecision {
    pub approved: bool,
}

async fn resolve_approval(
    State(state): State<ServerState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ApprovalDecision>,
) -> Response {
    if state.approvals.resolve(&id, body.approved).await {
        Json(json!({"resolved": id, "approved": body.approved})).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"approval not found or already resolved"})),
        )
            .into_response()
    }
}

#[derive(Debug, Deserialize)]
pub struct ChangesQuery {
    #[serde(default)]
    pub run: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
}

async fn changes(
    State(state): State<ServerState>,
    Query(query): Query<ChangesQuery>,
) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database) {
        Ok(store) => {
            let workspace = query.workspace.as_deref().map(|path| {
                PathBuf::from(path)
                    .canonicalize()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|_| path.to_string())
            });
            let run_id = match query.run {
                Some(run) => Some(run),
                None => store
                    .latest_undoable_run(workspace.as_deref())
                    .ok()
                    .flatten(),
            };
            match run_id {
                Some(run_id) => match store.list_file_changes(&run_id, 10_000) {
                    Ok(changes) => Json(json!({"run_id": run_id, "changes": changes})),
                    Err(error) => {
                        Json(json!({"run_id": run_id, "changes": [], "error": error.to_string()}))
                    }
                },
                None => Json(json!({"run_id": null, "changes": []})),
            }
        }
        Err(error) => Json(json!({"changes": [], "error": error.to_string()})),
    }
}

#[derive(Debug, Deserialize)]
pub struct UndoRequest {
    pub run_id: String,
    pub workspace: String,
    /// Explicit confirmation is required; the endpoint never undoes silently.
    #[serde(default)]
    pub confirm: bool,
}

async fn undo(State(state): State<ServerState>, Json(body): Json<UndoRequest>) -> Response {
    if !state.allow_writes {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"undo requires a write-enabled server"})),
        )
            .into_response();
    }
    if !body.confirm {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"undo requires confirm=true"})),
        )
            .into_response();
    }
    match MemoryStore::open(&state.paths.database).and_then(|store| {
        tv_runtime::journal::undo_run(
            &store,
            PathBuf::from(&body.workspace).as_path(),
            &body.run_id,
        )
    }) {
        Ok(report) => Json(report).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn replay_recordings(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let mut recordings = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&state.paths.recordings) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(run_id) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            let metadata = entry.metadata().ok();
            let events = std::fs::read_to_string(&path)
                .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
                .unwrap_or(0);
            recordings.push(json!({
                "run_id": run_id,
                "bytes": metadata.as_ref().map(|value| value.len()).unwrap_or(0),
                "modified_unix": metadata
                    .and_then(|value| value.modified().ok())
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs())
                    .unwrap_or(0),
                "events": events,
            }));
        }
    }
    recordings.sort_by(|left, right| {
        right["modified_unix"]
            .as_u64()
            .cmp(&left["modified_unix"].as_u64())
    });
    Json(json!({"recordings": recordings}))
}

async fn replay_events(
    State(state): State<ServerState>,
    AxumPath(run_id): AxumPath<String>,
) -> Response {
    if run_id.is_empty()
        || !run_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"invalid run id"})),
        )
            .into_response();
    }
    let path = state.paths.recordings.join(format!("{run_id}.jsonl"));
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let events = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .collect::<Vec<_>>();
            Json(json!({"run_id": run_id, "events": events})).into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"recording not found"})),
        )
            .into_response(),
    }
}

async fn skills(
    State(state): State<ServerState>,
    Query(query): Query<ListQuery>,
) -> Json<serde_json::Value> {
    let workspace = query
        .workspace
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let dirs = tv_runtime::skills::workspace_skill_dirs(&state.paths, &workspace);
    match SkillRegistry::load_dirs(&dirs) {
        Ok(registry) => Json(json!({
            "skills": registry.list().iter().map(|skill| json!({
                "name": skill.name,
                "description": skill.description,
                "path": skill.path,
                "source": skill.source,
            })).collect::<Vec<_>>()
        })),
        Err(error) => Json(json!({"skills": [], "error": error.to_string()})),
    }
}

async fn memory(
    State(state): State<ServerState>,
    Query(query): Query<ListQuery>,
) -> Json<serde_json::Value> {
    match MemoryStore::open(&state.paths.database) {
        Ok(store) => {
            let limit = query.limit.unwrap_or(50);
            let result = match query
                .query
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                Some(text) => store.search_memories(None, text, limit),
                None => store.list_memories(limit),
            };
            match result {
                Ok(records) => Json(json!({"memory": records})),
                Err(error) => Json(json!({"memory": [], "error": error.to_string()})),
            }
        }
        Err(error) => Json(json!({"memory": [], "error": error.to_string()})),
    }
}

async fn mcp_servers(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await;
    Json(json!({
        "servers": config.mcp_servers.iter().map(|(name, server)| json!({
            "name": name,
            "transport": server.transport,
            "enabled": server.enabled,
            "command": server.command,
            "url": server.url,
        })).collect::<Vec<_>>()
    }))
}

#[derive(Debug, Deserialize)]
struct ProviderBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    api_key_env: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    model: Option<String>,
}

fn provider_kind(
    value: Option<&str>,
    preset: Option<&tv_providers::catalog::Preset>,
) -> TvResult<ProviderKind> {
    match value.map(|kind| kind.to_ascii_lowercase()).as_deref() {
        Some("openai") => Ok(ProviderKind::Openai),
        Some("anthropic") => Ok(ProviderKind::Anthropic),
        Some("ollama") => Ok(ProviderKind::Ollama),
        Some("custom") => Ok(ProviderKind::Custom),
        Some(other) => Err(TvError::Config(format!("unknown provider kind `{other}`"))),
        None => Ok(preset
            .map(|preset| preset.kind)
            .unwrap_or(ProviderKind::Openai)),
    }
}

async fn providers(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await.clone();
    let rows: Vec<serde_json::Value> = config
        .providers
        .iter()
        .map(|(name, provider)| {
            json!({
                "name": name,
                "kind": provider.kind,
                "base_url": provider.base_url,
                "enabled": provider.enabled,
                "api_key_env": provider.api_key_env,
                "key_present": provider.api_key_env.as_deref().map(|env| {
                    std::env::var(env).map(|value| !value.trim().is_empty()).unwrap_or(false)
                }),
                "model_count": config.models.iter().filter(|model| model.provider == *name).count(),
                "models": config.models.iter().filter(|model| model.provider == *name).map(|model| format!("{}/{}", model.provider, model.id)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let presets: Vec<serde_json::Value> = tv_providers::catalog()
        .into_iter()
        .map(|preset| {
            json!({
                "id": preset.id,
                "name": preset.name,
                "kind": preset.kind,
                "base_url": preset.base_url,
                "api_key_env": preset.api_key_env,
                "local": preset.local,
                "notes": preset.notes,
            })
        })
        .collect();
    Json(json!({"providers": rows, "presets": presets}))
}

async fn save_provider(
    State(state): State<ServerState>,
    Json(body): Json<ProviderBody>,
) -> Response {
    let result = async {
        let preset = body.preset.as_deref().and_then(tv_providers::find);
        let name = body
            .name
            .clone()
            .or_else(|| preset.as_ref().map(|preset| preset.id.to_string()))
            .ok_or_else(|| TvError::Config("provider name or preset is required".into()))?;
        if name.trim().is_empty() || name.contains(char::is_whitespace) {
            return Err(TvError::Config(
                "provider name must be a single token".into(),
            ));
        }
        let kind = provider_kind(body.kind.as_deref(), preset.as_ref())?;
        let base_url = body
            .base_url
            .clone()
            .or_else(|| preset.as_ref().map(|preset| preset.base_url.to_string()))
            .ok_or_else(|| TvError::Config("base_url or preset is required".into()))?;
        let api_key_env = body.api_key_env.clone().or_else(|| {
            preset
                .as_ref()
                .and_then(|preset| preset.api_key_env.map(str::to_string))
        });
        let mut config = state.config.write().await;
        config.providers.insert(
            name.clone(),
            ProviderConfig {
                kind,
                base_url,
                api_key_env,
                headers: Default::default(),
                organization: None,
                timeout_seconds: 120,
                enabled: body.enabled.unwrap_or(true),
            },
        );
        if let Some(key) = body.api_key.as_deref().filter(|key| !key.trim().is_empty()) {
            let passphrase = Config::credentials_passphrase().ok_or_else(|| {
                TvError::Config(
                    "set TV_MASTER_KEY or TV_PASSPHRASE before storing an API key".into(),
                )
            })?;
            let mut store = CredentialStore::open(&state.paths.credentials, passphrase)?;
            store.set(&name, key.trim())?;
        }
        if let Some(model_id) = body
            .model
            .as_deref()
            .filter(|model| !model.trim().is_empty())
        {
            if !config
                .models
                .iter()
                .any(|model| model.provider == name && model.id == model_id)
            {
                config.models.push(ModelConfig {
                    provider: name.clone(),
                    id: model_id.to_string(),
                    display_name: model_id.to_string(),
                    context_window: 32_000,
                    max_output_tokens: 4096,
                    tools: true,
                    structured_output: true,
                    vision: false,
                    local: matches!(kind, ProviderKind::Ollama),
                    ..Default::default()
                });
            }
        }
        config.validate()?;
        config.save(&state.config_path)?;
        Ok::<_, TvError>(json!({"saved": true, "name": name}))
    }
    .await;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn discover_models(State(state): State<ServerState>) -> Response {
    let result = async {
        let config = state.config.read().await.clone();
        let registry = Registry::from_config(&config, &state.paths)?;
        let discovered = registry.discover_models().await;
        let mut added = Vec::new();
        let mut errors = Vec::new();
        let mut guard = state.config.write().await;
        for (provider, result) in discovered {
            match result {
                Ok(models) => {
                    for model in models {
                        if !guard
                            .models
                            .iter()
                            .any(|item| item.provider == provider && item.id == model.id)
                        {
                            guard
                                .models
                                .push(tv_providers::config_from_discovered(&provider, &model));
                            added.push(format!("{}/{}", provider, model.id));
                        }
                    }
                }
                Err(error) => errors.push(format!("{provider}: {error}")),
            }
        }
        guard.save(&state.config_path)?;
        Ok::<_, TvError>(json!({
            "added": added,
            "total": guard.models.len(),
            "errors": errors,
        }))
    }
    .await;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

fn known_roles_json(config: &Config) -> serde_json::Value {
    let roles = [
        AgentRole::Default,
        AgentRole::Planner,
        AgentRole::Coder,
        AgentRole::Reviewer,
        AgentRole::Thinking,
        AgentRole::Fast,
        AgentRole::Explorer,
        AgentRole::Debugger,
        AgentRole::Summarizer,
        AgentRole::Commit,
        AgentRole::Vision,
        AgentRole::Embedding,
    ];
    let effective: BTreeMap<&str, Option<&str>> = roles
        .iter()
        .map(|role| (role.label(), config.role_model(*role)))
        .collect();
    json!({
        "roles": config.roles,
        "effective": effective,
        "known_roles": roles.iter().map(|role| role.label()).collect::<Vec<_>>(),
        "profiles": config.profiles.iter().map(|(name, profile)| (name.clone(), json!({
            "model": profile.model,
            "role": profile.role,
            "mode": profile.mode,
            "planner_model": profile.planner_model,
        }))).collect::<BTreeMap<_, _>>(),
    })
}

async fn roles(State(state): State<ServerState>) -> Json<serde_json::Value> {
    let config = state.config.read().await.clone();
    Json(known_roles_json(&config))
}

#[derive(Debug, Deserialize)]
struct ModelBindingBody {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

fn model_known(config: &Config, key: &str) -> bool {
    config.models.iter().any(|model| {
        format!("{}/{}", model.provider, model.id).eq_ignore_ascii_case(key)
            || model.id.eq_ignore_ascii_case(key)
    })
}

async fn set_role(
    State(state): State<ServerState>,
    AxumPath(role): AxumPath<String>,
    Json(body): Json<ModelBindingBody>,
) -> Response {
    let result = async {
        if AgentRole::parse(&role).is_none() {
            return Err(TvError::Config(format!("unknown model role `{role}`")));
        }
        let mut config = state.config.write().await;
        match body
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(model) => {
                if !model_known(&config, model) {
                    return Err(TvError::Config(format!(
                        "model `{model}` is not configured"
                    )));
                }
                config.roles.insert(role, model.to_string());
            }
            None => {
                config.roles.remove(&role);
            }
        }
        config.validate()?;
        config.save(&state.config_path)?;
        Ok::<_, TvError>(known_roles_json(&config))
    }
    .await;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn set_profile_model(
    State(state): State<ServerState>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<ModelBindingBody>,
) -> Response {
    let result = async {
        let mut config = state.config.write().await;
        if !config.profiles.contains_key(&name) {
            return Err(TvError::Config(format!("unknown agent profile `{name}`")));
        }
        let model = body
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        if let Some(model) = &model {
            if !model_known(&config, model) {
                return Err(TvError::Config(format!(
                    "model `{model}` is not configured"
                )));
            }
        }
        if let Some(role) = body.role.as_deref() {
            let trimmed = role.trim();
            if !trimmed.is_empty() && AgentRole::parse(trimmed).is_none() {
                return Err(TvError::Config(format!("unknown role `{trimmed}`")));
            }
        }
        let profile = config.profiles.get_mut(&name).expect("profile checked");
        profile.model = model;
        if let Some(role) = body.role.as_deref() {
            let trimmed = role.trim();
            profile.role = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        config.validate()?;
        config.save(&state.config_path)?;
        Ok::<_, TvError>(json!({"saved": true, "profile": name}))
    }
    .await;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn tools() -> Json<serde_json::Value> {
    let registry = ToolRegistry::builtin();
    Json(json!({"tools": registry.definitions(&[])}))
}

async fn delegate(State(state): State<ServerState>, Json(body): Json<SubagentRequest>) -> Response {
    if !state.allow_writes {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"delegation requires a write-enabled server"})),
        )
            .into_response();
    }
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let config = state.config.read().await.clone();
    let approver = Arc::new(ApiApprover::new(
        state.approvals.clone(),
        Duration::from_secs(600),
    ));
    let factory = SubagentFactory::new(config, state.paths, workspace, approver);
    match factory.run(body).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => ApiError(error).into_response(),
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
    pub model: Option<String>,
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
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub auto_plan: Option<bool>,
}

async fn run(State(state): State<ServerState>, Json(body): Json<RunRequest>) -> Response {
    match execute_run(state, body, None, None).await {
        Ok(report) => Json(report).into_response(),
        Err(error) => ApiError(error).into_response(),
    }
}

async fn run_stream(State(state): State<ServerState>, Json(body): Json<RunRequest>) -> Response {
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<StreamEvent>();
    let (sse_tx, sse_rx) = tokio::sync::mpsc::unbounded_channel::<Result<Event, Infallible>>();
    tokio::spawn(async move {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let task =
            tokio::spawn(async move { execute_run(state, body, Some(event_tx), Some(flag)).await });
        loop {
            let event = tokio::select! {
                event = event_rx.recv() => event,
                // The client pressed Cancel or went away: stop working.
                _ = sse_tx.closed() => {
                    cancel.store(true, Ordering::SeqCst);
                    break;
                }
            };
            let Some(event) = event else { break };
            let payload = serde_json::to_string(&event).unwrap_or_default();
            if sse_tx
                .send(Ok(Event::default().event("stream").data(payload)))
                .is_err()
            {
                cancel.store(true, Ordering::SeqCst);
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

async fn execute_run(
    state: ServerState,
    body: RunRequest,
    stream_sink: Option<tokio::sync::mpsc::UnboundedSender<StreamEvent>>,
    cancel: Option<Arc<AtomicBool>>,
) -> TvResult<RunReport> {
    let workspace = body
        .workspace
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let snapshot = state.config.read().await.clone();
    let default_profile = snapshot.default_profile.clone();
    let mut config = snapshot.with_workspace(&workspace)?;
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
        Arc::new(ApiApprover::new(
            state.approvals.clone(),
            Duration::from_secs(600),
        ))
    } else {
        Arc::new(AutoApprover { allow: false })
    };
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: state.paths,
        workspace,
        profile: body.profile.unwrap_or(default_profile),
        approver,
    })
    .await?;
    let mut options = RunOptions::new(body.task);
    options.mode = body.mode;
    options.model = body.model.filter(|model| !model.trim().is_empty());
    options.session_id = body.session_id;
    options.resume = body.resume;
    options.verification_commands = if state.allow_writes {
        body.verification_commands
    } else {
        Vec::new()
    };
    options.max_iterations = body.max_iterations;
    options.plan_id = body.plan_id;
    options.auto_plan = body.auto_plan;
    options.stream_sink = stream_sink;
    options.cancel = cancel;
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
            "/v1/run/stream",
            "/v1/metrics",
            "/v1/sessions",
            "/v1/sessions/{id}",
            "/v1/plans",
            "/v1/plans/{id}",
            "/v1/checkpoints/{session}",
            "/v1/tools",
            "/v1/diff",
            "/v1/agents/delegate",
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
    async fn approval_broker_wakes_the_blocked_run() {
        let broker = ApprovalBroker::default();
        let waiter = broker.clone();
        let task = tokio::spawn(async move {
            waiter
                .request(
                    ApprovalRequest {
                        tool: "run_command".into(),
                        summary: "cargo test".into(),
                        risk: tv_core::models::RiskLevel::Normal,
                        command: Some("cargo test".into()),
                        path: None,
                    },
                    Duration::from_secs(5),
                )
                .await
        });
        let id = loop {
            if let Some(item) = broker.list().await.first() {
                break item.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert_eq!(broker.list().await.len(), 1);
        assert!(broker.resolve(&id, true).await);
        assert!(task.await.unwrap());
        assert!(broker.list().await.is_empty());
    }

    #[tokio::test]
    async fn approvals_endpoint_is_authenticated() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths: Paths::for_home(temp.path()),
            token: Some("secret".into()),
            allow_writes: true,
            approvals: ApprovalBroker::default(),
        };
        let app = router(state);
        let unauthorized = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/approvals")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let authorized = app
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/approvals")
                    .header("authorization", "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authorized.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_is_public() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config::default();
        let paths = Paths::for_home(temp.path());
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(config)),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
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
mod config_api_tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use serde_json::Value;
    use tower::ServiceExt;

    fn state(temp: &tempfile::TempDir) -> ServerState {
        let paths = Paths::for_home(temp.path().join("home"));
        paths.ensure().unwrap();
        let mut config = Config::default();
        config.models.push(ModelConfig {
            provider: "ollama".into(),
            id: "qwen2.5-coder:7b".into(),
            display_name: "qwen2.5-coder:7b".into(),
            context_window: 32_000,
            max_output_tokens: 4096,
            tools: true,
            local: true,
            ..Default::default()
        });
        ServerState {
            config: Arc::new(tokio::sync::RwLock::new(config)),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        }
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let body = match body {
            Some(body) => Body::from(body.to_string()),
            None => Body::empty(),
        };
        let request = Request::builder()
            .header("host", "localhost")
            .method(method)
            .uri(uri)
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn requests_from_other_computers_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let state = state(&temp);
        let config = state.config.clone();
        let app = router(state);
        let send = |method: &'static str,
                    uri: &'static str,
                    headers: Vec<(&'static str, &'static str)>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", "Bearer secret")
                    .header("content-type", "application/json");
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                app.oneshot(request.body(Body::from("{}")).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };
        let local = vec![("host", "127.0.0.1:8787")];
        assert_eq!(send("GET", "/v1/models", local).await, StatusCode::OK);
        let rebinding = vec![("host", "attacker.example:8787")];
        assert_eq!(
            send("GET", "/v1/models", rebinding).await,
            StatusCode::FORBIDDEN
        );
        // A tunnel that lets the caller choose the Host header.
        let tunnel = vec![("host", "localhost"), ("x-forwarded-for", "203.0.113.9")];
        assert_eq!(
            send("GET", "/v1/models", tunnel).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send("GET", "/v1/models", vec![]).await,
            StatusCode::FORBIDDEN
        );

        config.write().await.server.allowed_hosts = vec!["agent.example".into()];
        let named = vec![
            ("host", "agent.example"),
            ("x-forwarded-for", "203.0.113.9"),
        ];
        assert_eq!(
            send("GET", "/v1/models", named.clone()).await,
            StatusCode::OK
        );
        assert_eq!(
            send("POST", "/v1/providers", named).await,
            StatusCode::FORBIDDEN,
            "a read-only server must not accept new provider addresses remotely"
        );
    }

    #[test]
    fn token_comparison_needs_the_whole_token() {
        assert!(same_token("secret", "secret"));
        assert!(!same_token("secre", "secret"));
        assert!(!same_token("secreT", "secret"));
        assert!(!same_token("", "secret"));
        assert_eq!(host_name("[::1]:8787"), "[::1]");
    }

    #[tokio::test]
    async fn provider_and_model_routing_endpoints_persist() {
        let temp = tempfile::tempdir().unwrap();
        let app = router(state(&temp));

        let (status, body) = call(
            &app,
            "POST",
            "/v1/roles/planner",
            Some(json!({"model":"ollama/qwen2.5-coder:7b"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["roles"]["planner"], "ollama/qwen2.5-coder:7b");
        assert_eq!(body["effective"]["planner"], "ollama/qwen2.5-coder:7b");

        let (status, body) = call(
            &app,
            "POST",
            "/v1/agents/engineer/model",
            Some(json!({"model":"ollama/qwen2.5-coder:7b","role":"coder"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, roles) = call(&app, "GET", "/v1/roles", None).await;
        assert_eq!(
            roles["profiles"]["engineer"]["model"],
            "ollama/qwen2.5-coder:7b"
        );
        assert_eq!(roles["profiles"]["engineer"]["role"], "coder");

        let (status, body) = call(
            &app,
            "POST",
            "/v1/providers",
            Some(json!({
                "name": "local-ollama",
                "kind": "ollama",
                "base_url": "http://127.0.0.1:11434"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, providers) = call(&app, "GET", "/v1/providers", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(providers["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|provider| provider["name"] == "local-ollama"));
        assert!(temp.path().join("config.toml").is_file());
    }

    #[tokio::test]
    async fn unknown_role_and_model_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let app = router(state(&temp));
        let (status, _) = call(
            &app,
            "POST",
            "/v1/roles/not-a-role",
            Some(json!({"model":"ollama/qwen2.5-coder:7b"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &app,
            "POST",
            "/v1/roles/planner",
            Some(json!({"model":"missing/model"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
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
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths: Paths::for_home(temp.path()),
            token: None,
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn plan_metrics_and_tool_endpoints_return_data_with_token() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(temp.path());
        paths.ensure().unwrap();
        {
            let store = MemoryStore::open(&paths.database).unwrap();
            let mut plan =
                tv_core::models::Plan::new("s-1", paths.data.display().to_string(), "test plan");
            plan.tasks.push(tv_core::models::PlanTask {
                id: "task-1".into(),
                title: "inspect".into(),
                description: String::new(),
                acceptance: vec![],
                dependencies: vec![],
                agent: None,
                files: vec![],
                status: tv_core::models::TaskStatus::Pending,
                notes: String::new(),
            });
            store.save_plan(&plan).unwrap();
            store
                .save_session(&tv_core::models::SessionState {
                    id: "s-1".into(),
                    workspace: "ws".into(),
                    profile: "engineer".into(),
                    status: "completed".into(),
                    created_at: chrono::Utc::now(),
                    updated_at: chrono::Utc::now(),
                    messages: vec![tv_core::models::Message::user("checkpoint storage")],
                })
                .unwrap();
        }
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let app = router(state);
        for uri in [
            "/v1/metrics",
            "/v1/plans",
            "/v1/tools",
            "/v1/sessions?query=checkpoint",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri(uri)
                        .header("authorization", "Bearer secret")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
        }
        let body = to_bytes(
            app.clone()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri("/v1/plans")
                        .header("authorization", "Bearer secret")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            64 * 1024,
        )
        .await
        .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["plans"].as_array().unwrap().len(), 1);
        let tools = to_bytes(
            app.clone()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri("/v1/tools")
                        .header("authorization", "Bearer secret")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .into_body(),
            256 * 1024,
        )
        .await
        .unwrap();
        let tools: Value = serde_json::from_slice(&tools).unwrap();
        assert!(tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "edit_file"));
        let unauthorized = app
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/plans")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn undo_replay_and_catalog_endpoints_work() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(temp.path());
        paths.ensure().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("a.txt");
        std::fs::write(&file, "new").unwrap();
        {
            let store = MemoryStore::open(&paths.database).unwrap();
            store
                .record_file_change(
                    "run-undo",
                    "session-undo",
                    &file.to_string_lossy(),
                    "write",
                    true,
                    Some(b"old"),
                    Some(b"new"),
                )
                .unwrap();
            std::fs::create_dir_all(&paths.recordings).unwrap();
            std::fs::write(
                paths.recordings.join("run-undo.jsonl"),
                "{\"type\":\"tv.run_started\"}\n",
            )
            .unwrap();
        }
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: true,
            approvals: ApprovalBroker::default(),
        };
        let app = router(state);
        let changes = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/changes?run=run-undo")
                    .header("authorization", "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(changes.status(), StatusCode::OK);
        let replay = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/v1/replay/run-undo")
                    .header("authorization", "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::OK);
        for uri in ["/v1/skills", "/v1/memory", "/v1/mcp", "/v1/replay"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri(uri)
                        .header("authorization", "Bearer secret")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
        }
        let undo = app
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method("POST")
                    .uri("/v1/undo")
                    .header("authorization", "Bearer secret")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "run_id": "run-undo",
                            "workspace": workspace.to_string_lossy(),
                            "confirm": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(undo.status(), StatusCode::OK);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
    }

    #[tokio::test]
    async fn read_only_server_rejects_verification_commands() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths: Paths::for_home(temp.path()),
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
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
    async fn only_local_apps_may_read_the_api_from_a_page() {
        let temp = tempfile::tempdir().unwrap();
        let state = ServerState {
            config: Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path: temp.path().join("config.toml"),
            paths: Paths::for_home(temp.path()),
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        for (origin, allowed) in [
            ("http://tauri.localhost", true),
            ("tauri://localhost", true),
            ("http://localhost:1420", true),
            ("https://evil.example", false),
            ("http://tauri.localhost.evil.example", false),
        ] {
            let response = router(state.clone())
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri("/health")
                        .header("origin", origin)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response
                    .headers()
                    .contains_key("access-control-allow-origin"),
                allowed,
                "{origin}"
            );
        }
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
            config: Arc::new(tokio::sync::RwLock::new(config)),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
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
            config: Arc::new(tokio::sync::RwLock::new(config)),
            config_path: temp.path().join("config.toml"),
            paths,
            token: Some("secret".into()),
            allow_writes: false,
            approvals: ApprovalBroker::default(),
        };
        let response = router(state)
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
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
