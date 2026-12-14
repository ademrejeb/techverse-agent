use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            ..Default::default()
        }
    }
    pub fn tool(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_call_id: Some(call_id.into()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u32,
    #[serde(default)]
    pub output_tokens: u32,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl Usage {
    pub fn total(&self) -> u32 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
    pub fn add(&mut self, other: Usage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (Some(a), Some(b)) => Some(a + b),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub response_format: Option<Value>,
    #[serde(default)]
    pub stream: bool,
    /// Ask providers that support explicit cache markers to cache the stable
    /// prompt prefix. Providers with automatic caching ignore this flag.
    #[serde(default)]
    pub prompt_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatResponse {
    pub model: String,
    pub message: Message,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Openai,
    Anthropic,
    Ollama,
    Custom,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub streaming: bool,
    pub tools: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub embeddings: bool,
    pub rerank: bool,
    pub model_listing: bool,
    pub prompt_caching: bool,
    /// Provider exposes an explicit reasoning/thinking control.
    #[serde(default)]
    pub reasoning: bool,
    /// Provider supports multiple tool calls in one assistant message.
    #[serde(default)]
    pub parallel_tool_calls: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub provider: String,
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    pub context_window: u32,
    pub max_output_tokens: u32,
    #[serde(default)]
    pub capabilities: ProviderCapabilities,
    #[serde(default)]
    pub input_cost_per_million: Option<f64>,
    #[serde(default)]
    pub output_cost_per_million: Option<f64>,
    #[serde(default)]
    pub local: bool,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub reliability: Option<f64>,
    #[serde(default)]
    pub notes: String,
}

impl ModelProfile {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
    pub fn estimated_cost(&self, usage: &Usage) -> Option<f64> {
        let input = self.input_cost_per_million?;
        let output = self.output_cost_per_million?;
        Some(
            usage.input_tokens as f64 / 1_000_000.0 * input
                + usage.output_tokens as f64 / 1_000_000.0 * output,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskKind {
    SimpleEdit,
    Exploration,
    Planning,
    Architecture,
    Debugging,
    Refactoring,
    TestGeneration,
    CodeReview,
    Documentation,
    Security,
    Research,
    ToolExecution,
    ComplexReasoning,
}

impl TaskKind {
    pub fn label(self) -> &'static str {
        match self {
            TaskKind::SimpleEdit => "simple-edit",
            TaskKind::Exploration => "exploration",
            TaskKind::Planning => "planning",
            TaskKind::Architecture => "architecture",
            TaskKind::Debugging => "debugging",
            TaskKind::Refactoring => "refactoring",
            TaskKind::TestGeneration => "test-generation",
            TaskKind::CodeReview => "code-review",
            TaskKind::Documentation => "documentation",
            TaskKind::Security => "security",
            TaskKind::Research => "research",
            TaskKind::ToolExecution => "tool-execution",
            TaskKind::ComplexReasoning => "complex-reasoning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoutingStrategy {
    CheapestCapable,
    FastestCapable,
    HighestQuality,
    LocalFirst,
    CloudFirst,
    PrivacyFirst,
    Balanced,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDecision {
    pub model: ModelProfile,
    pub task: TaskKind,
    pub strategy: RoutingStrategy,
    pub score: f64,
    pub reason: String,
    pub fallback: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentMode {
    Direct,
    Plan,
    Autonomous,
    Review,
    Research,
    LocalEfficient,
    SpecDriven,
}

impl AgentMode {
    pub fn label(self) -> &'static str {
        match self {
            AgentMode::Direct => "direct",
            AgentMode::Plan => "plan",
            AgentMode::Autonomous => "autonomous",
            AgentMode::Review => "review",
            AgentMode::Research => "research",
            AgentMode::LocalEfficient => "local-efficient",
            AgentMode::SpecDriven => "spec-driven",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentRole {
    Default,
    Planner,
    Coder,
    Reviewer,
    Fast,
    Explorer,
    Debugger,
    Summarizer,
    Commit,
    Vision,
    Embedding,
}

impl AgentRole {
    pub fn label(self) -> &'static str {
        match self {
            AgentRole::Default => "default",
            AgentRole::Planner => "planner",
            AgentRole::Coder => "coder",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Fast => "fast",
            AgentRole::Explorer => "explorer",
            AgentRole::Debugger => "debugger",
            AgentRole::Summarizer => "summarizer",
            AgentRole::Commit => "commit",
            AgentRole::Vision => "vision",
            AgentRole::Embedding => "embedding",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.trim().to_ascii_lowercase().as_str() {
            "default" => AgentRole::Default,
            "planner" => AgentRole::Planner,
            "coder" => AgentRole::Coder,
            "reviewer" => AgentRole::Reviewer,
            "fast" => AgentRole::Fast,
            "explorer" => AgentRole::Explorer,
            "debugger" => AgentRole::Debugger,
            "summarizer" => AgentRole::Summarizer,
            "commit" => AgentRole::Commit,
            "vision" => AgentRole::Vision,
            "embedding" => AgentRole::Embedding,
            _ => return None,
        })
    }
    /// Default agent profile used when a subagent is delegated this role.
    pub fn profile(self) -> &'static str {
        match self {
            AgentRole::Default | AgentRole::Coder => "engineer",
            AgentRole::Planner => "architect",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Fast => "fast",
            AgentRole::Explorer => "explorer",
            AgentRole::Debugger => "debugger",
            AgentRole::Summarizer => "summarizer",
            AgentRole::Commit => "commit",
            AgentRole::Vision => "vision",
            AgentRole::Embedding => "engineer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionLevel {
    ReadOnly,
    WorkspaceWrite,
    ShellRestricted,
    Network,
    Elevated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    Off,
    Process,
    Auto,
    Strict,
    Docker,
    /// Windows AppContainer/Windows Sandbox API isolation (no admin), using
    /// the `sandboxrs-windows` backend. Unsupported on other platforms.
    AppContainer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Informational,
    Normal,
    Elevated,
    Destructive,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub ok: bool,
    pub content: String,
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub project: Option<String>,
    pub kind: String,
    pub content: String,
    pub source: String,
    pub confidence: f64,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub run_id: String,
    pub session_id: String,
    pub status: String,
    pub mode: AgentMode,
    pub task: String,
    pub answer: String,
    pub model: String,
    pub provider: String,
    pub usage: Usage,
    pub iterations: u32,
    pub tool_calls: u32,
    #[serde(default)]
    pub tool_names: Vec<String>,
    /// Validated lifecycle states visited by this run, oldest first.
    #[serde(default)]
    pub states: Vec<AgentState>,
    #[serde(default)]
    pub plan_id: Option<String>,
    /// Non-fatal warnings such as hook failures or fallback decisions.
    #[serde(default)]
    pub warnings: Vec<String>,
    pub verification: Vec<VerificationResult>,
    pub context: ContextReport,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextReport {
    pub used_tokens: u32,
    pub budget_tokens: u32,
    pub dropped_messages: usize,
    pub sections: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationResult {
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub id: String,
    pub workspace: String,
    pub profile: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub messages: Vec<Message>,
}
