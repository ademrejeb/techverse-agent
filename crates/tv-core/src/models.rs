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

/// Explicit execution lifecycle of one agent run. The runtime only moves
/// through transitions allowed by [`AgentState::can_transition`], so a crash
/// cannot leave a run claiming a state it never reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AgentState {
    #[default]
    Idle,
    Understanding,
    Planning,
    AwaitingApproval,
    Executing,
    WaitingForTools,
    Delegating,
    Verifying,
    Recovering,
    Completed,
    Failed,
    Cancelled,
}

impl AgentState {
    pub fn label(self) -> &'static str {
        match self {
            AgentState::Idle => "idle",
            AgentState::Understanding => "understanding",
            AgentState::Planning => "planning",
            AgentState::AwaitingApproval => "awaiting-approval",
            AgentState::Executing => "executing",
            AgentState::WaitingForTools => "waiting-for-tools",
            AgentState::Delegating => "delegating",
            AgentState::Verifying => "verifying",
            AgentState::Recovering => "recovering",
            AgentState::Completed => "completed",
            AgentState::Failed => "failed",
            AgentState::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            AgentState::Completed | AgentState::Failed | AgentState::Cancelled
        )
    }

    pub fn can_transition(self, next: AgentState) -> bool {
        use AgentState::*;
        if self == next {
            return true;
        }
        let allowed: &[AgentState] = match self {
            Idle => &[Understanding, Planning, Executing, Cancelled],
            Understanding => &[Planning, Executing, Recovering, Failed, Cancelled],
            Planning => &[AwaitingApproval, Executing, Failed, Cancelled],
            AwaitingApproval => &[Executing, Failed, Cancelled],
            Executing => &[
                WaitingForTools,
                Delegating,
                Verifying,
                Recovering,
                Completed,
                Failed,
                Cancelled,
            ],
            WaitingForTools => &[Executing, Recovering, Failed, Cancelled],
            Delegating => &[Executing, Recovering, Failed, Cancelled],
            Verifying => &[Executing, Recovering, Completed, Failed, Cancelled],
            Recovering => &[Executing, Verifying, Completed, Failed, Cancelled],
            Completed | Failed | Cancelled => &[],
        };
        allowed.contains(&next)
    }
}

/// Validated state holder. Transitions that skip lifecycle guarantees are
/// rejected instead of silently persisted.
#[derive(Debug, Clone, Default)]
pub struct StateMachine {
    pub state: AgentState,
    pub history: Vec<AgentState>,
}

impl StateMachine {
    pub fn new() -> Self {
        Self {
            state: AgentState::Idle,
            history: vec![AgentState::Idle],
        }
    }

    pub fn transition(&mut self, next: AgentState) -> crate::TvResult<()> {
        if !self.state.can_transition(next) {
            return Err(crate::TvError::Config(format!(
                "invalid agent state transition {} -> {}",
                self.state.label(),
                next.label()
            )));
        }
        if self.state != next {
            self.state = next;
            self.history.push(next);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TaskStatus {
    #[default]
    Pending,
    InProgress,
    Blocked,
    Completed,
    Abandoned,
}

impl TaskStatus {
    pub fn label(self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::InProgress => "in-progress",
            TaskStatus::Blocked => "blocked",
            TaskStatus::Completed => "completed",
            TaskStatus::Abandoned => "abandoned",
        }
    }
    pub fn is_done(self) -> bool {
        matches!(self, TaskStatus::Completed | TaskStatus::Abandoned)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub status: TaskStatus,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PlanStatus {
    #[default]
    Draft,
    Active,
    Completed,
    Abandoned,
}

impl PlanStatus {
    pub fn label(self) -> &'static str {
        match self {
            PlanStatus::Draft => "draft",
            PlanStatus::Active => "active",
            PlanStatus::Completed => "completed",
            PlanStatus::Abandoned => "abandoned",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub session_id: String,
    pub workspace: String,
    pub goal: String,
    #[serde(default)]
    pub status: PlanStatus,
    #[serde(default)]
    pub revision: u32,
    #[serde(default)]
    pub tasks: Vec<PlanTask>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Plan {
    pub fn new(
        session_id: impl Into<String>,
        workspace: impl Into<String>,
        goal: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            session_id: session_id.into(),
            workspace: workspace.into(),
            goal: goal.into(),
            status: PlanStatus::Active,
            revision: 1,
            tasks: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn pending_tasks(&self) -> impl Iterator<Item = &PlanTask> {
        self.tasks.iter().filter(|task| !task.status.is_done())
    }

    pub fn completion_report(&self) -> String {
        let total = self.tasks.len();
        let done = self
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Completed)
            .count();
        let blocked = self
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Blocked)
            .count();
        format!("{done}/{total} tasks completed, {blocked} blocked")
    }
}

/// One mutated workspace file recorded before/after a tool call. Metadata is
/// kept for listing; the optional before-content blob enables undo without
/// storing large binaries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    pub path: String,
    pub kind: String,
    pub before_exists: bool,
    pub before_sha256: Option<String>,
    pub after_sha256: Option<String>,
    pub before_size: u64,
    pub has_content: bool,
    pub created_at: DateTime<Utc>,
}

/// One durable snapshot of a run. Checkpoints are written between iterations so
/// an interrupted process can resume from the last completed tool call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: String,
    pub run_id: String,
    pub session_id: String,
    pub workspace: String,
    pub label: String,
    pub state: AgentState,
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub conversation: Vec<Message>,
    pub created_at: DateTime<Utc>,
}

/// Logical model role. Roles are resolved to concrete models through
/// `[roles]` in the configuration and fall back to profile/model routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentRole {
    Default,
    Planner,
    Coder,
    Reviewer,
    Thinking,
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
            AgentRole::Thinking => "thinking",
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
            "thinking" | "reasoning" | "think" => AgentRole::Thinking,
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
            AgentRole::Planner | AgentRole::Thinking => "architect",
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

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn state_machine_rejects_skipping_execution() {
        let mut machine = StateMachine::new();
        machine.transition(AgentState::Understanding).unwrap();
        assert!(machine.transition(AgentState::Completed).is_err());
        machine.transition(AgentState::Executing).unwrap();
        machine.transition(AgentState::WaitingForTools).unwrap();
        machine.transition(AgentState::Executing).unwrap();
        machine.transition(AgentState::Verifying).unwrap();
        machine.transition(AgentState::Completed).unwrap();
        assert_eq!(machine.history.last().copied(), Some(AgentState::Completed));
        assert!(machine.transition(AgentState::Executing).is_err());
    }

    #[test]
    fn plan_completion_counts_only_completed_tasks() {
        let mut plan = Plan::new("session", "/repo", "ship it");
        plan.tasks.push(PlanTask {
            id: "task-1".into(),
            title: "inspect".into(),
            description: String::new(),
            acceptance: vec!["files read".into()],
            dependencies: vec![],
            agent: None,
            files: vec![],
            status: TaskStatus::Completed,
            notes: String::new(),
        });
        plan.tasks.push(PlanTask {
            id: "task-2".into(),
            title: "patch".into(),
            status: TaskStatus::Blocked,
            ..plan.tasks[0].clone()
        });
        assert_eq!(plan.completion_report(), "1/2 tasks completed, 1 blocked");
        assert_eq!(plan.pending_tasks().count(), 1);
    }

    #[test]
    fn roles_have_default_profiles() {
        assert_eq!(AgentRole::parse("planner"), Some(AgentRole::Planner));
        assert_eq!(AgentRole::Planner.profile(), "architect");
        assert_eq!(AgentRole::Reviewer.profile(), "reviewer");
        assert_eq!(AgentRole::parse("nonsense"), None);
    }
}
