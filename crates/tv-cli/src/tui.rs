use std::collections::VecDeque;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::{mpsc, oneshot};

use tv_core::config::Config;
use tv_core::models::{
    AgentMode, AgentRole, ContextReport, Plan, RiskLevel, Role, RunReport, SessionState, Usage,
};
use tv_core::{Paths, StreamEvent, TvError, TvResult};
use tv_memory::MemoryStore;
use tv_runtime::{AgentRuntime, ApprovalRequest, Approver, RunOptions, RuntimeOptions};

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const PALETTE_ACTIONS: &[(&str, &str)] = &[
    ("New session", "/new"),
    ("Sessions", "/sessions"),
    ("Resume last session", "/resume"),
    ("Plan mode", "/plan"),
    ("Build mode", "/build"),
    ("Tasks and plan", "/tasks"),
    ("Context usage", "/context"),
    ("Compact session", "/compact"),
    ("Diff summary", "/diff"),
    ("Checkpoints", "/checkpoints"),
    ("Undo file changes", "/undo"),
    ("Models", "/models"),
    ("Providers", "/providers"),
    ("Agents and profiles", "/agents"),
    ("Model roles", "/roles"),
    ("Skills", "/skills"),
    ("MCP servers", "/mcp"),
    ("Tools", "/tools"),
    ("Clear transcript", "/clear"),
    ("Export transcript", "/export"),
    ("Help", "/help"),
    ("Quit", "/quit"),
];

struct ApprovalEnvelope {
    request: ApprovalRequest,
    reply: oneshot::Sender<bool>,
}

struct TuiApprover {
    tx: mpsc::UnboundedSender<ApprovalEnvelope>,
}

#[async_trait]
impl Approver for TuiApprover {
    async fn approve(&self, request: &ApprovalRequest) -> TvResult<bool> {
        let (reply, wait) = oneshot::channel();
        if self
            .tx
            .send(ApprovalEnvelope {
                request: request.clone(),
                reply,
            })
            .is_err()
        {
            return Ok(false);
        }
        Ok(wait.await.unwrap_or(false))
    }
}

struct PendingApproval {
    request: ApprovalRequest,
    reply: oneshot::Sender<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChatRole {
    User,
    Assistant,
    Tool,
    System,
}

struct ChatMessage {
    role: ChatRole,
    text: String,
    ok: Option<bool>,
}

struct Palette {
    index: usize,
    filter: String,
}

struct ChatApp {
    config: Config,
    config_path: PathBuf,
    reload_runtime: bool,
    skills: Vec<(String, String)>,
    mcp_status: Vec<(String, String)>,
    messages: Vec<ChatMessage>,
    input: String,
    cursor: usize,
    profile: String,
    workspace: PathBuf,
    models: Vec<String>,
    tools: Vec<String>,
    selected_model: Option<String>,
    session: Option<String>,
    model: String,
    provider: String,
    status: String,
    scroll: u16,
    follow: bool,
    busy: bool,
    cancel: bool,
    quit: bool,
    pending_task: Option<String>,
    pending_command: Option<String>,
    approval: Option<PendingApproval>,
    approvals: VecDeque<PendingApproval>,
    live_assistant: Option<usize>,
    last_usage: Usage,
    last_context: ContextReport,
    started_at: Option<Instant>,
    spinner: usize,
    input_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    show_help: bool,
    palette: Option<Palette>,
    paths: Paths,
    mode: Option<AgentMode>,
    sessions: Vec<(String, String, String)>,
    plan: Option<Plan>,
    agent_state: String,
    warnings: Vec<String>,
    last_tools: Vec<String>,
    git_branch: String,
    cancel_flag: Arc<AtomicBool>,
}

impl ChatApp {
    fn new(config: &Config, config_path: PathBuf, paths: Paths, workspace: PathBuf) -> Self {
        let models = config
            .models
            .iter()
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect();
        let mut app = Self {
            config: config.clone(),
            config_path,
            reload_runtime: false,
            skills: Vec::new(),
            mcp_status: Vec::new(),
            messages: Vec::new(),
            input: String::new(),
            cursor: 0,
            profile: config.default_profile.clone(),
            workspace,
            models,
            tools: Vec::new(),
            selected_model: None,
            session: None,
            model: "auto".into(),
            provider: "auto".into(),
            status: "ready".into(),
            scroll: 0,
            follow: true,
            busy: false,
            cancel: false,
            quit: false,
            pending_task: None,
            pending_command: None,
            approval: None,
            approvals: VecDeque::new(),
            live_assistant: None,
            last_usage: Usage::default(),
            last_context: ContextReport::default(),
            started_at: None,
            spinner: 0,
            input_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            show_help: false,
            palette: None,
            paths,
            mode: None,
            sessions: Vec::new(),
            plan: None,
            agent_state: "idle".into(),
            warnings: Vec::new(),
            last_tools: Vec::new(),
            git_branch: String::new(),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        app.refresh_workspace_state();
        app.system(
            "TechVerse Agent — interactive engineering session.\n\
             Type a task and press Enter. Use /help, Ctrl+K for the palette, or ? for keys.",
        );
        app
    }

    fn refresh_runtime(&mut self, runtime: &AgentRuntime) {
        self.models = runtime.models().iter().map(|model| model.key()).collect();
        self.tools = runtime.tool_names();
        self.skills = runtime.skill_catalog();
        self.mcp_status = runtime.mcp_status().to_vec();
        self.refresh_workspace_state();
    }

    fn reload_config(&mut self) -> Result<(), String> {
        let config = Config::load_workspace(&self.config_path, &self.workspace)
            .map_err(|error| error.to_string())?;
        self.config = config;
        Ok(())
    }

    fn model_key_exists(&self, key: &str) -> bool {
        self.config.models.iter().any(|model| {
            format!("{}/{}", model.provider, model.id).eq_ignore_ascii_case(key)
                || model.id.eq_ignore_ascii_case(key)
        })
    }

    fn refresh_workspace_state(&mut self) {
        if let Ok(memory) = MemoryStore::open(&self.paths.database) {
            self.sessions = memory
                .list_sessions(8)
                .unwrap_or_default()
                .into_iter()
                .map(|session| {
                    let task = session
                        .messages
                        .iter()
                        .rev()
                        .find(|message| message.role == Role::User)
                        .map(|message| tv_core::util::truncate_chars(message.content.trim(), 42))
                        .unwrap_or_else(|| "(no task)".into());
                    (session.id, session.status, task)
                })
                .collect();
            self.plan = memory
                .latest_plan(&self.workspace.display().to_string())
                .ok()
                .flatten();
        }
        self.git_branch = std::process::Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&self.workspace)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .unwrap_or_default();
    }

    fn push(&mut self, role: ChatRole, text: impl Into<String>, ok: Option<bool>) {
        self.messages.push(ChatMessage {
            role,
            text: text.into(),
            ok,
        });
        self.follow = true;
    }

    fn system(&mut self, text: impl Into<String>) {
        self.push(ChatRole::System, text, None);
    }

    fn user(&mut self, text: impl Into<String>) {
        self.push(ChatRole::User, text, None);
    }

    fn tool(&mut self, text: impl Into<String>) {
        self.push(ChatRole::Tool, text, None);
    }

    fn tool_result(&mut self, text: impl Into<String>, ok: bool) {
        self.push(ChatRole::Tool, text, Some(ok));
    }

    fn assistant(&mut self, text: impl Into<String>) -> usize {
        self.push(ChatRole::Assistant, text, None);
        self.messages.len() - 1
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
        self.history_index = None;
        self.history_draft.clear();
        if text.starts_with('/') {
            self.pending_command = Some(text);
            return;
        }
        self.input_history.push(text.clone());
        if self.input_history.len() > 100 {
            self.input_history.remove(0);
        }
        self.user(text.clone());
        self.pending_task = Some(text);
    }

    async fn execute_command(&mut self, runtime: &AgentRuntime, command: &str) {
        let mut parts = command.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("").trim();
        match name {
            "/quit" | "/exit" => self.quit = true,
            "/help" => self.show_help = true,
            "/clear" => {
                self.messages.clear();
                self.system("Transcript cleared. The runtime session is preserved.");
            }
            "/new" => {
                self.session = None;
                self.messages.clear();
                self.system("New session. The next task starts a fresh conversation.");
            }
            "/status" => self.system(format!(
                "profile={}  model={}  session={}  workspace={}  tools={}  skills={}  mcp={}  status={}",
                self.profile,
                self.selected_model.as_deref().unwrap_or("auto"),
                self.session.as_deref().unwrap_or("new"),
                self.workspace.display(),
                self.tools.len(),
                self.skills.len(),
                self.config.mcp_servers.len(),
                self.status
            )),
            "/models" => {
                if self.models.is_empty() {
                    self.system("No models configured. Run `tv model discover` outside the TUI.");
                } else {
                    let current = self.selected_model.as_deref().unwrap_or("auto");
                    let mut lines = vec![format!("Models (current: {current})")];
                    for (index, model) in self.models.iter().enumerate() {
                        lines.push(format!("  {}. {model}", index + 1));
                    }
                    lines.push("Use /model <number|key|auto>.".into());
                    self.system(lines.join("\n"));
                }
            }
            "/model" => {
                if arg.is_empty() {
                    self.system("Use /model <number|key|auto>; /models lists choices.");
                } else if arg.eq_ignore_ascii_case("auto") {
                    self.selected_model = None;
                    self.system("Model routing is automatic for the next task.");
                } else {
                    let picked = arg
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| index.checked_sub(1))
                        .and_then(|index| self.models.get(index).cloned())
                        .or_else(|| {
                            self.models
                                .iter()
                                .find(|model| {
                                    model.eq_ignore_ascii_case(arg)
                                        || model
                                            .split_once('/')
                                            .map(|(_, id)| id.eq_ignore_ascii_case(arg))
                                            .unwrap_or(false)
                                })
                                .cloned()
                        });
                    match picked {
                        Some(model) => {
                            self.selected_model = Some(model.clone());
                            self.system(format!("Pinned model: {model}"));
                        }
                        None => self.system(format!("Unknown model `{arg}`. Use /models.")),
                    }
                }
            }
            "/providers" => {
                let mut lines = vec![format!("Providers ({})", self.config.providers.len())];
                for (name, provider) in &self.config.providers {
                    let models = self
                        .config
                        .models
                        .iter()
                        .filter(|model| model.provider == *name)
                        .count();
                    let key = provider
                        .api_key_env
                        .as_deref()
                        .map(|env| {
                            if std::env::var(env).map(|v| !v.trim().is_empty()).unwrap_or(false) {
                                format!("key:{env}=set")
                            } else {
                                format!("key:{env}=missing")
                            }
                        })
                        .unwrap_or_else(|| "key:none".into());
                    lines.push(format!(
                        "  {}  kind={}  enabled={}  models={}  {}  {}",
                        name,
                        format!("{:?}", provider.kind).to_ascii_lowercase(),
                        provider.enabled,
                        models,
                        key,
                        provider.base_url
                    ));
                }
                lines.push("Add with `tv provider add <preset>`; discover models with `tv model discover`.".into());
                self.system(lines.join("\n"));
            }
            "/agents" => {
                let mut lines = vec![format!("Agent profiles ({})", self.config.profiles.len())];
                for (name, profile) in &self.config.profiles {
                    let role = profile.role.as_deref().unwrap_or("auto");
                    let model = profile.model.as_deref().unwrap_or("auto");
                    lines.push(format!(
                        "  {:<12} mode={:<12} role={:<10} model={}",
                        name,
                        profile.mode.label(),
                        role,
                        model
                    ));
                }
                lines.push("Use /profile <name> to switch; /agent-model <profile> <key|auto> to pin.".into());
                self.system(lines.join("\n"));
            }
            "/roles" => {
                let mut lines = vec!["Model roles (fallback when an agent has no model pin):".to_string()];
                for role in [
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
                ] {
                    let model = self.config.role_model(role).unwrap_or("auto");
                    lines.push(format!("  {:<12} {}", role.label(), model));
                }
                lines.push("Use /role <role> <model-key|auto>.".into());
                self.system(lines.join("\n"));
            }
            "/skills" => {
                if self.skills.is_empty() {
                    self.system("No skills discovered. Add SKILL.md folders under ~/.techverse skills, .agent/skills or skills/.");
                } else {
                    let mut lines = vec![format!("Skills ({})", self.skills.len())];
                    for (name, description) in &self.skills {
                        lines.push(format!(
                            "  {:<18} {}",
                            name,
                            tv_core::util::truncate_chars(description, 64)
                        ));
                    }
                    self.system(lines.join("\n"));
                }
            }
            "/mcp" => {
                let mut lines = vec![format!("MCP servers ({})", self.config.mcp_servers.len())];
                for (name, server) in &self.config.mcp_servers {
                    let status = self
                        .mcp_status
                        .iter()
                        .find(|(server_name, _)| server_name == name)
                        .map(|(_, status)| status.as_str())
                        .unwrap_or(if server.enabled { "not connected" } else { "disabled" });
                    lines.push(format!(
                        "  {:<14} {:<5} enabled={} {} — {}",
                        name,
                        server.transport,
                        server.enabled,
                        server
                            .url
                            .as_deref()
                            .or(server.command.as_deref())
                            .unwrap_or("-"),
                        status
                    ));
                }
                self.system(lines.join("\n"));
            }
            "/profile" | "/agent" => {
                if arg.is_empty() {
                    self.system(format!(
                        "Active profile: {}. Use /profile <name>; /agents lists profiles.",
                        self.profile
                    ));
                } else if self.config.profiles.contains_key(arg) {
                    self.profile = arg.to_string();
                    self.reload_runtime = true;
                    self.system(format!("Switched agent profile to {arg}."));
                } else {
                    self.system(format!("Unknown profile `{arg}`. Use /agents."));
                }
            }
            "/agent-model" => {
                let mut parts = arg.split_whitespace();
                let profile_name = parts.next().unwrap_or("");
                let wanted = parts.next().unwrap_or("");
                if profile_name.is_empty() || wanted.is_empty() {
                    self.system("Use /agent-model <profile> <model-key|auto>.");
                } else if wanted != "auto" && !self.model_key_exists(wanted) {
                    self.system(format!("Unknown model `{wanted}`. Use /models."));
                } else {
                    if let Some(profile) = self.config.profiles.get_mut(profile_name) {
                        profile.model = if wanted == "auto" {
                            None
                        } else {
                            Some(wanted.to_string())
                        };
                        match self.config.save(&self.config_path) {
                            Ok(()) => {
                                self.reload_runtime = true;
                                self.system(format!(
                                    "Profile `{profile_name}` model set to `{wanted}` (saved)."
                                ));
                            }
                            Err(error) => {
                                self.system(format!("Could not save config: {error}"));
                            }
                        }
                    } else {
                        self.system(format!("Unknown profile `{profile_name}`. Use /agents."));
                    }
                }
            }
            "/role" => {
                let mut parts = arg.splitn(2, char::is_whitespace);
                let role_name = parts.next().unwrap_or("").trim();
                let wanted = parts.next().unwrap_or("").trim();
                if role_name.is_empty() || wanted.is_empty() {
                    self.system("Use /role <role> <model-key|auto>.");
                } else if AgentRole::parse(role_name).is_none() {
                    self.system(format!("Unknown role `{role_name}`. Use /roles."));
                } else if wanted != "auto" && !self.model_key_exists(wanted) {
                    self.system(format!("Unknown model `{wanted}`. Use /models."));
                } else {
                    if wanted == "auto" {
                        self.config.roles.remove(role_name);
                    } else {
                        self.config
                            .roles
                            .insert(role_name.to_string(), wanted.to_string());
                    }
                    match self.config.validate().and_then(|_| self.config.save(&self.config_path)) {
                        Ok(()) => {
                            self.reload_runtime = true;
                            self.system(format!(
                                "Role `{role_name}` model set to `{wanted}` (saved)."
                            ));
                        }
                        Err(error) => {
                            self.system(format!("Could not save role model: {error}"));
                        }
                    }
                }
            }
            "/plan" => {
                self.mode = Some(AgentMode::Plan);
                self.system("Next task runs read-only in plan mode. /build switches back.");
            }
            "/build" => {
                self.mode = Some(AgentMode::Autonomous);
                self.system("Next task runs in build mode.");
            }
            "/tasks" => match MemoryStore::open(&self.paths.database).and_then(|memory| {
                memory.list_plans(Some(&self.workspace.display().to_string()), 10)
            }) {
                Ok(plans) if plans.is_empty() => {
                    self.system("No durable plans for this workspace.")
                }
                Ok(plans) => {
                    let mut lines =
                        vec!["Plans (see the inspector for the active plan)".to_string()];
                    for plan in plans {
                        lines.push(format!(
                            "  {} [{}] {} — {}",
                            &plan.id[..plan.id.len().min(8)],
                            plan.status.label(),
                            plan.completion_report(),
                            plan.goal
                        ));
                    }
                    self.system(lines.join("\n"));
                }
                Err(error) => self.system(format!("Could not read plans: {error}")),
            },
            "/context" => {
                let sections = self
                    .last_context
                    .sections
                    .iter()
                    .map(|(name, tokens)| format!("{name}={tokens}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.system(format!(
                    "context {}/{} tokens · {} dropped · {}",
                    self.last_context.used_tokens,
                    self.last_context.budget_tokens,
                    self.last_context.dropped_messages,
                    sections
                ));
            }
            "/compact" => match &self.session {
                Some(id) => match runtime.compact_session(id).await {
                    Ok((before, after)) => {
                        self.system(format!("Compacted session: {before} messages -> {after}"))
                    }
                    Err(error) => self.system(format!("Compaction failed: {error}")),
                },
                None => self.system("No persisted session to compact yet."),
            },
            "/diff" => {
                let output = std::process::Command::new("git")
                    .args(["diff", "--stat"])
                    .current_dir(&self.workspace)
                    .output();
                match output {
                    Ok(output) if output.status.success() => {
                        let text = String::from_utf8_lossy(&output.stdout);
                        self.system(if text.trim().is_empty() {
                            "Working tree is clean.".into()
                        } else {
                            text.trim().to_string()
                        });
                    }
                    Ok(output) => self.system(format!(
                        "git diff failed: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    )),
                    Err(error) => self.system(format!("git unavailable: {error}")),
                }
            }
            "/undo" => match MemoryStore::open(&self.paths.database) {
                Ok(memory) => {
                    let workspace = self
                        .workspace
                        .canonicalize()
                        .unwrap_or_else(|_| self.workspace.clone());
                    let run =
                        match memory.latest_undoable_run(Some(&workspace.display().to_string())) {
                            Ok(Some(run)) => run,
                            _ => {
                                self.system("No undoable file changes for this workspace.");
                                return;
                            }
                        };
                    if arg.eq_ignore_ascii_case("confirm") {
                        match tv_runtime::journal::undo_run(&memory, &workspace, &run) {
                            Ok(report) => self.system(format!(
                                "Undo {run}: {} restored, {} removed, {} skipped, {} conflict(s)",
                                report.restored.len(),
                                report.removed.len(),
                                report.skipped.len(),
                                report.conflicts.len()
                            )),
                            Err(error) => self.system(format!("Undo failed: {error}")),
                        }
                    } else {
                        match memory.list_file_changes(&run, 100) {
                            Ok(changes) => {
                                let mut lines = vec![format!(
                                    "Run {run}: {} recorded change(s). Use /undo confirm to apply.",
                                    changes.len()
                                )];
                                for change in changes {
                                    lines.push(format!("  {:<12} {}", change.kind, change.path));
                                }
                                self.system(lines.join("\n"));
                            }
                            Err(error) => self.system(format!("Could not read changes: {error}")),
                        }
                    }
                }
                Err(error) => self.system(format!("Could not open local state: {error}")),
            },
            "/checkpoints" => match &self.session {
                Some(id) => match MemoryStore::open(&self.paths.database)
                    .and_then(|memory| memory.list_checkpoints(id, 10))
                {
                    Ok(checkpoints) if checkpoints.is_empty() => {
                        self.system("No checkpoints for this session yet.")
                    }
                    Ok(checkpoints) => {
                        let mut lines = vec![
                            "Checkpoints (restore with tv restore <session> --checkpoint <id>)"
                                .to_string(),
                        ];
                        for checkpoint in checkpoints {
                            lines.push(format!(
                                "  {}  {}  {}",
                                checkpoint.id,
                                checkpoint.state.label(),
                                checkpoint.created_at.to_rfc3339()
                            ));
                        }
                        self.system(lines.join("\n"));
                    }
                    Err(error) => self.system(format!("Could not read checkpoints: {error}")),
                },
                None => self.system("No session selected."),
            },
            "/tools" => {
                if self.tools.is_empty() {
                    self.system("No tools are enabled for this profile.");
                } else {
                    self.system(format!(
                        "Enabled tools ({}):\n{}",
                        self.tools.len(),
                        self.tools
                            .iter()
                            .map(|tool| format!("  · {tool}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ));
                }
            }
            "/sessions" => match runtime.sessions(10) {
                Ok(sessions) if sessions.is_empty() => self.system("No persisted sessions yet."),
                Ok(sessions) => {
                    let mut lines = vec!["Recent sessions (use /resume <id>)".to_string()];
                    for session in sessions {
                        let task = session
                            .messages
                            .iter()
                            .rev()
                            .find(|message| message.role == Role::User)
                            .map(|message| {
                                tv_core::util::truncate_chars(message.content.trim(), 72)
                            })
                            .unwrap_or_else(|| "(no task)".into());
                        lines.push(format!(
                            "  {}  {}  {}",
                            &session.id[..session.id.len().min(8)],
                            session.status,
                            task
                        ));
                    }
                    self.system(lines.join("\n"));
                }
                Err(error) => self.system(format!("Could not list sessions: {error}")),
            },
            "/resume" => {
                if arg.is_empty() {
                    self.system("Use /resume <session-id>; /sessions lists ids.");
                } else {
                    match runtime.session(arg) {
                        Ok(Some(session)) => self.load_session(session),
                        Ok(None) => self.system(format!("Session `{arg}` was not found.")),
                        Err(error) => self.system(format!("Could not load session: {error}")),
                    }
                }
            }
            "/export" => {
                let path = if arg.is_empty() {
                    self.workspace.join("agent-transcript.md")
                } else {
                    PathBuf::from(arg)
                };
                match self.export_transcript(&path) {
                    Ok(()) => self.system(format!("Transcript written to {}", path.display())),
                    Err(error) => self.system(format!("Export failed: {error}")),
                }
            }
            _ => self.system(format!("Unknown command `{name}`. Use /help.")),
        }
    }

    fn load_session(&mut self, session: SessionState) {
        self.session = Some(session.id.clone());
        self.messages.clear();
        for message in &session.messages {
            match message.role {
                Role::User => self.user(message.content.clone()),
                Role::Assistant => {
                    if !message.content.trim().is_empty() {
                        self.assistant(message.content.clone());
                    }
                }
                Role::Tool => {
                    if !message.content.trim().is_empty() {
                        self.tool_result(
                            tv_core::util::truncate_chars(message.content.trim(), 4000),
                            true,
                        );
                    }
                }
                Role::System => {}
            }
        }
        self.system(format!(
            "Resumed session {} ({} messages).",
            &session.id[..session.id.len().min(8)],
            session.messages.len()
        ));
    }

    fn export_transcript(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = String::from("# TechVerse Agent transcript\n\n");
        for message in &self.messages {
            let label = match message.role {
                ChatRole::User => "you",
                ChatRole::Assistant => "agent",
                ChatRole::Tool => "tool",
                ChatRole::System => "system",
            };
            text.push_str(&format!("## {label}\n\n{}\n\n", message.text));
        }
        std::fs::write(path, text)
    }

    fn respond_approval(&mut self, approved: bool) {
        if let Some(approval) = self.approval.take() {
            let _ = approval.reply.send(approved);
            self.status = if approved { "approved" } else { "denied" }.into();
        }
        if self.approval.is_none() {
            self.approval = self.approvals.pop_front();
        }
    }

    fn enqueue_approval(&mut self, envelope: ApprovalEnvelope) {
        let pending = PendingApproval {
            request: envelope.request,
            reply: envelope.reply,
        };
        if self.approval.is_none() {
            self.approval = Some(pending);
        } else {
            self.approvals.push_back(pending);
        }
    }

    fn palette_actions(&self) -> Vec<(&'static str, &'static str)> {
        let filter = self
            .palette
            .as_ref()
            .map(|palette| palette.filter.to_ascii_lowercase())
            .unwrap_or_default();
        PALETTE_ACTIONS
            .iter()
            .copied()
            .filter(|(label, _)| filter.is_empty() || label.to_ascii_lowercase().contains(&filter))
            .collect()
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if self.approval.is_some() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.respond_approval(true)
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.respond_approval(false)
                }
                _ => {}
            }
            return;
        }
        if self.palette.is_some() {
            self.handle_palette_key(key);
            return;
        }
        if self.show_help {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter => {
                    self.show_help = false
                }
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('k') {
            self.palette = Some(Palette {
                index: 0,
                filter: String::new(),
            });
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if self.busy {
                self.cancel = true;
                self.status = "cancelling".into();
            } else {
                self.quit = true;
            }
            return;
        }
        if self.busy {
            match key.code {
                KeyCode::Esc => {
                    self.cancel = true;
                    self.status = "cancelling".into();
                }
                KeyCode::PageUp => {
                    self.follow = false;
                    self.scroll = self.scroll.saturating_sub(8);
                }
                KeyCode::PageDown => self.scroll = self.scroll.saturating_add(8),
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('p') => {
                    self.pending_command = Some("/sessions".into());
                    return;
                }
                KeyCode::Char('t') => {
                    self.pending_command = Some("/tasks".into());
                    return;
                }
                KeyCode::Char('r') => {
                    self.history_up();
                    return;
                }
                KeyCode::Char('l') => {
                    self.messages.clear();
                    self.system("Transcript cleared. Runtime state is preserved.");
                    return;
                }
                KeyCode::Char('a') => self.cursor = 0,
                KeyCode::Char('e') => self.cursor = self.input.len(),
                KeyCode::Char('u') => {
                    self.input.clear();
                    self.cursor = 0;
                }
                KeyCode::Char('w') => self.delete_word(),
                KeyCode::Char('j') => self.insert_newline(),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Enter
                if key.modifiers.contains(KeyModifiers::SHIFT)
                    || key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.insert_newline()
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.move_left(),
            KeyCode::Right => self.move_right(),
            KeyCode::Home => {
                self.cursor = self.input[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
            }
            KeyCode::End => {
                self.cursor = self.input[self.cursor..]
                    .find('\n')
                    .map_or(self.input.len(), |i| self.cursor + i)
            }
            KeyCode::Up => self.history_up(),
            KeyCode::Down => self.history_down(),
            KeyCode::PageUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(8);
            }
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(8),
            KeyCode::Esc => {
                self.input.clear();
                self.cursor = 0;
                self.status = "input cleared".into();
            }
            KeyCode::Char('?') if self.input.is_empty() => self.show_help = true,
            KeyCode::Char(c) => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                self.follow = true;
            }
            _ => {}
        }
    }

    fn handle_palette_key(&mut self, key: KeyEvent) {
        let actions = self.palette_actions();
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match key.code {
            KeyCode::Esc => self.palette = None,
            KeyCode::Up => palette.index = palette.index.saturating_sub(1),
            KeyCode::Down => {
                if !actions.is_empty() {
                    palette.index = (palette.index + 1).min(actions.len() - 1);
                }
            }
            KeyCode::Backspace => {
                palette.filter.pop();
                palette.index = 0;
            }
            KeyCode::Enter => {
                if let Some((_, command)) = actions.get(palette.index).copied() {
                    self.palette = None;
                    self.pending_command = Some(command.to_string());
                }
            }
            KeyCode::Char(c) => {
                palette.filter.push(c);
                palette.index = 0;
            }
            _ => {}
        }
    }

    fn insert_newline(&mut self) {
        self.input.insert(self.cursor, '\n');
        self.cursor += 1;
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.input[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.input.replace_range(prev..self.cursor, "");
        self.cursor = prev;
    }

    fn delete(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let next = self.input[self.cursor..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| self.cursor + index)
            .unwrap_or(self.input.len());
        self.input.replace_range(self.cursor..next, "");
    }

    fn delete_word(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.input[..self.cursor]
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_whitespace())
            .map(|(index, _)| index)
            .unwrap_or(0);
        let start = self.input[..start]
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map(|(index, _)| index + 1)
            .unwrap_or(0);
        self.input.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    fn move_left(&mut self) {
        if let Some((index, _)) = self.input[..self.cursor].char_indices().next_back() {
            self.cursor = index;
        }
    }

    fn move_right(&mut self) {
        if let Some((index, _)) = self.input[self.cursor..].char_indices().nth(1) {
            self.cursor += index;
        } else {
            self.cursor = self.input.len();
        }
    }

    fn history_up(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let index = match self.history_index {
            Some(index) => index.saturating_sub(1),
            None => {
                self.history_draft = self.input.clone();
                self.input_history.len() - 1
            }
        };
        self.history_index = Some(index);
        self.input = self.input_history[index].clone();
        self.cursor = self.input.len();
    }

    fn history_down(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.input_history.len() {
            self.history_index = Some(index + 1);
            self.input = self.input_history[index + 1].clone();
        } else {
            self.history_index = None;
            self.input = std::mem::take(&mut self.history_draft);
        }
        self.cursor = self.input.len();
    }

    fn stream_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Delta { content } => {
                let index = self.live_assistant.unwrap_or_else(|| self.assistant(""));
                self.live_assistant = Some(index);
                if let Some(message) = self.messages.get_mut(index) {
                    message.text.push_str(&content);
                }
                self.status = "streaming".into();
                self.follow = true;
            }
            StreamEvent::Reasoning { .. } => self.status = "thinking".into(),
            StreamEvent::ToolCall {
                name, arguments, ..
            } => {
                let args = tv_core::util::truncate_chars(
                    &serde_json::to_string(&arguments).unwrap_or_default(),
                    240,
                );
                self.tool(format!("⚙ {name}  {args}"));
                self.status = format!("tool: {name}");
            }
            StreamEvent::ToolResult {
                name, ok, output, ..
            } => {
                let marker = if ok { "✓" } else { "✗" };
                self.tool_result(
                    format!("{marker} {}", summarize_tool_output(&name, &output)),
                    ok,
                );
                self.status = if ok {
                    format!("tool ok: {name}")
                } else {
                    format!("tool failed: {name}")
                };
            }
            StreamEvent::Done { usage } => {
                self.last_usage = usage;
                self.status = format!(
                    "done · {} in / {} out",
                    self.last_usage.input_tokens, self.last_usage.output_tokens
                );
            }
        }
    }

    fn finish(&mut self, result: TvResult<RunReport>) {
        match result {
            Ok(report) => {
                let answer = report.answer.clone();
                if let Some(index) = self.live_assistant {
                    if let Some(message) = self.messages.get_mut(index) {
                        if !answer.is_empty() {
                            message.text = answer;
                        }
                    }
                } else {
                    self.assistant(answer);
                }
                self.session = Some(report.session_id.clone());
                self.model = report.model.clone();
                self.provider = report.provider.clone();
                self.last_usage = report.usage;
                self.last_context = report.context.clone();
                self.agent_state = report
                    .states
                    .last()
                    .map(|state| state.label().to_string())
                    .unwrap_or_else(|| report.status.clone());
                self.warnings = report.warnings.clone();
                self.last_tools = report.tool_names.clone();
                for warning in &report.warnings {
                    self.system(format!("warning: {warning}"));
                }
                self.refresh_workspace_state();
                if report.status == "completed" {
                    self.status = format!(
                        "completed · {} tool call(s) · {} in / {} out",
                        report.tool_calls, report.usage.input_tokens, report.usage.output_tokens
                    );
                } else {
                    self.status = format!(
                        "{}: {}",
                        report.status,
                        report.error.clone().unwrap_or_default()
                    );
                }
                if !report.tool_names.is_empty() {
                    self.system(format!("tools used: {}", report.tool_names.join(", ")));
                }
                for verification in report.verification {
                    self.system(format!(
                        "verify {}: {}",
                        verification.command,
                        if verification.success { "ok" } else { "failed" }
                    ));
                }
            }
            Err(error) => {
                let index = self.live_assistant.unwrap_or_else(|| self.assistant(""));
                if let Some(message) = self.messages.get_mut(index) {
                    message.text = format!("request failed: {error}");
                }
                self.status = format!("failed: {error}");
            }
        }
        self.busy = false;
        self.cancel = false;
        self.cancel_flag.store(false, Ordering::SeqCst);
        self.live_assistant = None;
        self.follow = true;
        self.started_at = None;
        self.approval = None;
        self.approvals.clear();
    }
}

pub async fn run(
    config: Config,
    config_path: PathBuf,
    paths: Paths,
    workspace: PathBuf,
    initial_task: Option<String>,
) -> TvResult<()> {
    if !io::stdout().is_terminal() {
        return Err(TvError::Config(
            "the TUI requires an interactive terminal".into(),
        ));
    }
    let (approval_tx, approval_rx) = mpsc::unbounded_channel();
    let approver = Arc::new(TuiApprover { tx: approval_tx });
    let mut runtime = AgentRuntime::new(RuntimeOptions {
        config: config.clone(),
        paths: paths.clone(),
        workspace: workspace.clone(),
        profile: config.default_profile.clone(),
        approver: approver.clone(),
    })
    .await?;

    let mut app = ChatApp::new(&config, config_path, paths.clone(), workspace.clone());
    app.refresh_runtime(&runtime);
    if !config.is_trusted(&workspace)
        && (workspace.join(".tv.toml").exists() || workspace.join(".tv/plugins").exists())
    {
        app.system(
            "This folder has its own settings or plugins. They stay off until you run `tv trust` in it."
                .to_string(),
        );
    }
    if let Some(task) = initial_task.filter(|task| !task.trim().is_empty()) {
        app.user(task.clone());
        app.pending_task = Some(task);
    }
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = event_loop(
        &mut terminal,
        &mut app,
        &mut runtime,
        &approver,
        &paths,
        &workspace,
        approval_rx,
    )
    .await;
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut ChatApp,
    runtime: &mut AgentRuntime,
    approver: &Arc<TuiApprover>,
    paths: &Paths,
    workspace: &Path,
    mut approvals: mpsc::UnboundedReceiver<ApprovalEnvelope>,
) -> TvResult<()> {
    let mut changed = true;
    loop {
        // Nothing moves while idle, so draw only after something happened.
        if changed {
            terminal.draw(|frame| draw(frame, app))?;
            changed = false;
        }
        while event::poll(Duration::from_millis(0))? {
            if let Event::Key(key) = event::read()? {
                app.handle_key(key);
            }
            changed = true;
        }
        if app.quit {
            return Ok(());
        }
        if let Some(command) = app.pending_command.take() {
            app.execute_command(&*runtime, &command).await;
            if app.reload_runtime {
                app.reload_runtime = false;
                if let Err(error) = app.reload_config() {
                    app.system(format!("Could not reload config: {error}"));
                }
                match AgentRuntime::new(RuntimeOptions {
                    config: app.config.clone(),
                    paths: paths.clone(),
                    workspace: workspace.to_path_buf(),
                    profile: app.profile.clone(),
                    approver: approver.clone(),
                })
                .await
                {
                    Ok(next) => {
                        *runtime = next;
                        app.refresh_runtime(&*runtime);
                        app.system(format!(
                            "Runtime reloaded: profile={} · skills={} · tools={}",
                            app.profile,
                            app.skills.len(),
                            app.tools.len()
                        ));
                    }
                    Err(error) => app.system(format!("Runtime reload failed: {error}")),
                }
            }
            changed = true;
            continue;
        }
        if let Some(task) = app.pending_task.take() {
            run_task(terminal, app, &*runtime, &mut approvals, task).await?;
            changed = true;
            continue;
        }
        if let Ok(envelope) = approvals.try_recv() {
            app.enqueue_approval(envelope);
            changed = true;
            continue;
        }
        tokio::select! {
            Some(envelope) = approvals.recv() => {
                app.enqueue_approval(envelope);
                changed = true;
            }
            _ = tokio::time::sleep(Duration::from_millis(30)) => {}
        }
    }
}

async fn run_task(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut ChatApp,
    runtime: &AgentRuntime,
    approvals: &mut mpsc::UnboundedReceiver<ApprovalEnvelope>,
    task: String,
) -> TvResult<()> {
    let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
    let mut options = RunOptions::new(task);
    options.model = app.selected_model.clone();
    options.session_id = app.session.clone();
    options.mode = app.mode.or(Some(AgentMode::Autonomous));
    options.max_iterations = Some(16);
    options.cancel = Some(app.cancel_flag.clone());
    options.stream_sink = Some(stream_tx);
    let mut future = Box::pin(runtime.run(options));
    app.busy = true;
    app.cancel = false;
    app.started_at = Some(Instant::now());
    app.live_assistant = Some(app.assistant(""));
    app.status = "working".into();

    loop {
        app.spinner = app.spinner.wrapping_add(1);
        terminal.draw(|frame| draw(frame, app))?;
        while event::poll(Duration::from_millis(0))? {
            if let Event::Key(key) = event::read()? {
                app.handle_key(key);
            }
        }
        if app.quit {
            return Ok(());
        }
        if app.cancel {
            app.cancel_flag.store(true, Ordering::SeqCst);
            app.status = "cancelling…".into();
            app.cancel = false;
        }
        while let Ok(envelope) = approvals.try_recv() {
            app.enqueue_approval(envelope);
        }
        while let Ok(event) = stream_rx.try_recv() {
            app.stream_event(event);
        }
        tokio::select! {
            result = &mut future => {
                app.finish(result);
                break;
            }
            Some(event) = stream_rx.recv() => app.stream_event(event),
            Some(envelope) = approvals.recv() => app.enqueue_approval(envelope),
            _ = tokio::time::sleep(Duration::from_millis(16)) => {}
        }
    }
    Ok(())
}

fn draw(frame: &mut Frame<'_>, app: &mut ChatApp) {
    let area = frame.area();
    let input_lines = app.input.lines().count().max(1) as u16;
    let input_height = (input_lines + 2).clamp(3, 8);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(4),
            Constraint::Length(input_height),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, chunks[0], app);
    let show_panels = area.width >= 100 && area.height >= 22;
    if show_panels {
        let inspector = if area.width >= 132 {
            32
        } else if area.width >= 110 {
            28
        } else {
            26
        };
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(26),
                Constraint::Min(30),
                Constraint::Length(inspector),
            ])
            .split(chunks[1]);
        draw_sidebar(frame, body[0], app);
        draw_conversation(frame, body[1], app);
        draw_inspector(frame, body[2], app);
    } else {
        draw_conversation(frame, chunks[1], app);
    }
    draw_input(frame, chunks[2], app);
    draw_footer(frame, chunks[3], app);

    if let Some(palette) = &app.palette {
        draw_palette(frame, area, app, palette);
    }
    if app.show_help {
        draw_help(frame, area);
    }
    if let Some(approval) = &app.approval {
        draw_approval(frame, area, approval);
    }
}

fn panel_block(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(Span::styled(
            title.into(),
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD),
        ))
}

fn draw_sidebar(frame: &mut Frame<'_>, area: Rect, app: &ChatApp) {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        "SESSIONS",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    if app.sessions.is_empty() {
        lines.push(Line::from(Span::styled(
            "  no persisted sessions",
            Style::default().fg(Color::DarkGray),
        )));
    }
    for (id, status, task) in &app.sessions {
        let current = app.session.as_deref() == Some(id.as_str());
        lines.push(Line::from(vec![
            Span::styled(
                if current { "› " } else { "  " },
                Style::default().fg(Color::Cyan),
            ),
            Span::styled(
                format!("{:<8} ", &id[..id.len().min(8)]),
                Style::default().fg(if status == "interrupted" {
                    Color::Yellow
                } else {
                    Color::Gray
                }),
            ),
            Span::raw(tv_core::util::truncate_chars(task, 14)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "PLAN",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    match &app.plan {
        None => lines.push(Line::from(Span::styled(
            "  no active plan",
            Style::default().fg(Color::DarkGray),
        ))),
        Some(plan) => {
            lines.push(Line::from(Span::styled(
                format!(
                    "  [{}] {}/{} done",
                    plan.status.label(),
                    plan.tasks
                        .iter()
                        .filter(|task| task.status == tv_core::models::TaskStatus::Completed)
                        .count(),
                    plan.tasks.len()
                ),
                Style::default().fg(Color::Gray),
            )));
            for task in &plan.tasks {
                let marker = match task.status {
                    tv_core::models::TaskStatus::Completed => "✓",
                    tv_core::models::TaskStatus::InProgress => "→",
                    tv_core::models::TaskStatus::Blocked => "!",
                    tv_core::models::TaskStatus::Abandoned => "−",
                    tv_core::models::TaskStatus::Pending => "·",
                };
                let color = match task.status {
                    tv_core::models::TaskStatus::Completed => Color::Green,
                    tv_core::models::TaskStatus::Blocked => Color::Red,
                    tv_core::models::TaskStatus::InProgress => Color::Yellow,
                    _ => Color::Gray,
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("  {marker} "), Style::default().fg(color)),
                    Span::raw(tv_core::util::truncate_chars(&task.title, 18)),
                ]));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "AGENT",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!("  profile {}", app.profile)));
    lines.push(Line::from(format!(
        "  mode    {}",
        app.mode.map(AgentMode::label).unwrap_or("default")
    )));
    frame.render_widget(
        Paragraph::new(lines).block(panel_block(" Workspace ")),
        area,
    );
}

fn draw_inspector(frame: &mut Frame<'_>, area: Rect, app: &ChatApp) {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        "RUNTIME",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!("  state   {}", app.agent_state)));
    lines.push(Line::from(format!("  model   {}", app.model)));
    lines.push(Line::from(format!("  provider {}", app.provider)));
    if !app.git_branch.is_empty() {
        lines.push(Line::from(format!(
            "  branch  {}",
            tv_core::util::truncate_chars(&app.git_branch, 15)
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "CONTEXT",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    let ratio = if app.last_context.budget_tokens == 0 {
        0.0
    } else {
        app.last_context.used_tokens as f32 / app.last_context.budget_tokens as f32
    };
    let filled = (ratio.clamp(0.0, 1.0) * 8.0).round() as usize;
    lines.push(Line::from(vec![
        Span::styled("[", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "#".repeat(filled),
            Style::default().fg(if ratio > 0.85 {
                Color::Red
            } else {
                Color::Green
            }),
        ),
        Span::styled("-".repeat(8 - filled), Style::default().fg(Color::DarkGray)),
        Span::raw(format!(
            "] {:.0}% {:.1}/{:.0}k",
            ratio * 100.0,
            app.last_context.used_tokens as f32 / 1000.0,
            app.last_context.budget_tokens as f32 / 1000.0
        )),
    ]));
    for (name, tokens) in &app.last_context.sections {
        lines.push(Line::from(Span::styled(
            format!("  {name:<9} {tokens}"),
            Style::default().fg(Color::Gray),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "KNOWLEDGE",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!(
        "  {} skills · {} mcp · {} providers",
        app.skills.len(),
        app.config.mcp_servers.len(),
        app.config.providers.len()
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "TOOLS",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(format!(
        "  enabled {} · used today {}",
        app.tools.len(),
        app.last_tools.len()
    )));
    if !app.last_tools.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(
                "  {}",
                tv_core::util::truncate_chars(&app.last_tools.join(", "), 64)
            ),
            Style::default().fg(Color::DarkGray),
        )));
    }
    if !app.warnings.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "WARNINGS",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )));
        for warning in app.warnings.iter().take(4) {
            lines.push(Line::from(Span::styled(
                format!("  {}", tv_core::util::truncate_chars(warning, 44)),
                Style::default().fg(Color::Yellow),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "KEYS",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    for hint in [
        "Ctrl+K palette",
        "Ctrl+P sessions",
        "Ctrl+T tasks",
        "Ctrl+R history",
        "?      help",
        "Esc    cancel",
    ] {
        lines.push(Line::from(Span::styled(
            format!("  {hint}"),
            Style::default().fg(Color::DarkGray),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).block(panel_block(" Inspector ")),
        area,
    );
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, app: &ChatApp) {
    let elapsed = app
        .started_at
        .map(|started| started.elapsed().as_secs())
        .unwrap_or(0);
    let status = if app.busy {
        format!(
            "{} working {}s",
            SPINNER[app.spinner % SPINNER.len()],
            elapsed
        )
    } else {
        tv_core::util::truncate_chars(&app.status, 48)
    };
    let model = app.selected_model.as_deref().unwrap_or("auto");
    let session = app.session.as_deref().unwrap_or("new");
    let width = area.width as usize;
    let workspace_budget = width.saturating_sub(62).max(12);
    let model_budget = width.saturating_sub(68).max(12);
    let context = if app.last_context.budget_tokens == 0 {
        "ctx —".to_string()
    } else {
        format!(
            "ctx {}/{}",
            app.last_context.used_tokens, app.last_context.budget_tokens
        )
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(
                " ◆ TechVerse Agent ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                tv_core::util::truncate_chars(
                    &app.workspace.display().to_string(),
                    workspace_budget,
                ),
                Style::default().fg(Color::Gray),
            ),
            Span::raw("  "),
            Span::styled(
                tv_core::util::truncate_chars(&status, 28),
                Style::default().fg(Color::Yellow),
            ),
        ]),
        Line::from(vec![
            Span::styled(" model ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                tv_core::util::truncate_chars(model, model_budget),
                Style::default().fg(Color::Cyan),
            ),
            Span::styled("  session ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                &session[..session.len().min(8)],
                Style::default().fg(Color::Gray),
            ),
            Span::styled("  tools ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                app.tools.len().to_string(),
                Style::default().fg(Color::Gray),
            ),
            Span::styled("  ", Style::default()),
            Span::styled(context, Style::default().fg(Color::Gray)),
            Span::styled(
                format!(
                    "  {} in / {} out",
                    app.last_usage.input_tokens, app.last_usage.output_tokens
                ),
                Style::default().fg(Color::Gray),
            ),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), area);
}

fn summarize_tool_output(name: &str, output: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(output.trim()) {
        if let Some(object) = value.as_object() {
            if object.contains_key("exit_code") || name == "run_command" {
                let exit = object
                    .get("exit_code")
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "?".into());
                let mut text = format!("{name} · exit {exit}");
                if let Some(stdout) = object.get("stdout").and_then(|value| value.as_str()) {
                    if !stdout.trim().is_empty() {
                        text.push_str("\nstdout:\n");
                        text.push_str(&tv_core::util::truncate_chars(stdout.trim(), 1200));
                    }
                }
                if let Some(stderr) = object.get("stderr").and_then(|value| value.as_str()) {
                    if !stderr.trim().is_empty() {
                        text.push_str("\nstderr:\n");
                        text.push_str(&tv_core::util::truncate_chars(stderr.trim(), 1200));
                    }
                }
                return text;
            }
            if let Some(summary) = object.get("summary").and_then(|value| value.as_str()) {
                return format!("{name} · {summary}");
            }
        }
    }
    format!(
        "{name}\n{}",
        tv_core::util::truncate_chars(output.trim(), 1200)
    )
}

fn draw_conversation(frame: &mut Frame<'_>, area: Rect, app: &mut ChatApp) {
    let mut lines: Vec<Line> = Vec::new();
    for message in &app.messages {
        push_message_lines(&mut lines, message);
        lines.push(Line::from(""));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(format!(" Conversation · {} messages ", app.messages.len()));
    let inner_width = area.width.saturating_sub(2).max(1) as usize;
    let total: usize = lines
        .iter()
        .map(|line| {
            let width = line.width();
            if width == 0 {
                1
            } else {
                width.div_ceil(inner_width)
            }
        })
        .sum();
    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    let viewport = area.height.saturating_sub(2) as usize;
    let max_scroll = total.saturating_sub(viewport) as u16;
    if app.follow {
        app.scroll = max_scroll;
    } else {
        app.scroll = app.scroll.min(max_scroll);
    }
    let conversation = paragraph.scroll((app.scroll, 0));
    frame.render_widget(conversation, area);
}

fn draw_input(frame: &mut Frame<'_>, area: Rect, app: &ChatApp) {
    let title = if app.busy {
        " Agent is working · Esc cancels "
    } else {
        " Prompt · Enter sends · Shift+Enter newline "
    };
    let input = Paragraph::new(app.input.as_str())
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(if app.busy {
                    Color::DarkGray
                } else {
                    Color::Cyan
                }))
                .title(title),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(input, area);
    if !app.busy && app.approval.is_none() && app.palette.is_none() && !app.show_help {
        let before = &app.input[..app.cursor];
        let line = before.matches('\n').count() as u16;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() as u16;
        let x = area
            .x
            .saturating_add(2)
            .saturating_add(column)
            .min(area.right().saturating_sub(2));
        let y = area
            .y
            .saturating_add(1)
            .saturating_add(line)
            .min(area.bottom().saturating_sub(2));
        frame.set_cursor_position(Position { x, y });
    }
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, app: &ChatApp) {
    let plan = app
        .plan
        .as_ref()
        .map(|plan| plan.completion_report())
        .unwrap_or_else(|| "no plan".into());
    let branch = if app.git_branch.is_empty() {
        "-"
    } else {
        app.git_branch.as_str()
    };
    let footer = Line::from(vec![
        Span::styled(
            format!(" {} ", app.agent_state),
            Style::default().fg(Color::Black).bg(Color::Cyan),
        ),
        Span::styled(" branch ", Style::default().fg(Color::DarkGray)),
        Span::styled(branch, Style::default().fg(Color::Gray)),
        Span::styled("  plan ", Style::default().fg(Color::DarkGray)),
        Span::styled(plan, Style::default().fg(Color::Gray)),
        Span::styled("  mode ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            app.mode.map(AgentMode::label).unwrap_or("default"),
            Style::default().fg(Color::Gray),
        ),
        Span::styled("   Enter", Style::default().fg(Color::Cyan)),
        Span::raw(" send "),
        Span::styled("Ctrl+K", Style::default().fg(Color::Cyan)),
        Span::raw(" palette "),
        Span::styled("Ctrl+T", Style::default().fg(Color::Cyan)),
        Span::raw(" tasks "),
        Span::styled("?", Style::default().fg(Color::Cyan)),
        Span::raw(" help "),
        Span::styled("Esc", Style::default().fg(Color::Cyan)),
        Span::raw(if app.busy { " cancel" } else { " clear" }),
    ]);
    frame.render_widget(Paragraph::new(footer), area);
}

fn push_message_lines(lines: &mut Vec<Line>, message: &ChatMessage) {
    let (label, color) = match message.role {
        ChatRole::User => ("you", Color::Cyan),
        ChatRole::Assistant => ("agent", Color::Green),
        ChatRole::Tool => (
            "tool",
            if message.ok == Some(false) {
                Color::Red
            } else {
                Color::Yellow
            },
        ),
        ChatRole::System => ("·", Color::DarkGray),
    };
    let text = if message.text.is_empty() {
        "…"
    } else {
        &message.text
    };
    let mut first = true;
    if message.role == ChatRole::Assistant {
        push_markdown(lines, text, label, color, &mut first);
    } else {
        for text_line in text.lines() {
            if first {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{label:>5} "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(text_line.to_string()),
                ]));
                first = false;
            } else {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::raw(text_line.to_string()),
                ]));
            }
        }
    }
    if first {
        lines.push(Line::from(Span::styled(
            format!("{label:>5} "),
            Style::default().fg(color),
        )));
    }
}

fn push_markdown(lines: &mut Vec<Line>, text: &str, label: &str, color: Color, first: &mut bool) {
    let mut code = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            lines.push(Line::from(vec![
                Span::raw("      "),
                Span::styled(format!("│ {line}"), Style::default().fg(Color::LightGreen)),
            ]));
            *first = false;
            continue;
        }
        let (prefix, body, style) = if let Some(heading) = trimmed.strip_prefix('#') {
            (
                "",
                heading.trim_start_matches('#').trim(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            ("• ", item, Style::default().fg(Color::Gray))
        } else {
            ("", line, Style::default().fg(Color::Gray))
        };
        let mut spans = Vec::new();
        if *first {
            spans.push(Span::styled(
                format!("{label:>5} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
            *first = false;
        } else {
            spans.push(Span::raw("      "));
        }
        spans.push(Span::raw(prefix));
        spans.extend(inline_spans(body));
        lines.push(Line::from(spans).style(style));
    }
}

fn inline_spans(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (index, part) in text.split('`').enumerate() {
        if part.is_empty() {
            continue;
        }
        if index % 2 == 1 {
            spans.push(Span::styled(
                part.to_string(),
                Style::default().fg(Color::Yellow),
            ));
            continue;
        }
        for (bold_index, segment) in part.split("**").enumerate() {
            if segment.is_empty() {
                continue;
            }
            if bold_index % 2 == 1 {
                spans.push(Span::styled(
                    segment.to_string(),
                    Style::default().add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::raw(segment.to_string()));
            }
        }
    }
    spans
}

fn draw_palette(frame: &mut Frame<'_>, area: Rect, app: &ChatApp, palette: &Palette) {
    let actions = app.palette_actions();
    let width = area.width.min(64);
    let height = (actions.len() as u16 + 4).min(area.height);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let mut lines = vec![Line::from(vec![
        Span::styled("⌘ ", Style::default().fg(Color::Cyan)),
        Span::styled(
            "Command palette",
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  filter: {}", palette.filter),
            Style::default().fg(Color::DarkGray),
        ),
    ])];
    if actions.is_empty() {
        lines.push(Line::from("  no matching actions"));
    }
    for (index, (label, _)) in actions.iter().enumerate() {
        let selected = index == palette.index;
        lines.push(Line::from(Span::styled(
            format!("  {} {label}", if selected { "›" } else { " " }),
            if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            },
        )));
    }
    lines.push(Line::from(Span::styled(
        "  ↑/↓ move · Enter run · Esc close",
        Style::default().fg(Color::DarkGray),
    )));
    let modal = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Palette "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn draw_help(frame: &mut Frame<'_>, area: Rect) {
    let width = area.width.min(82);
    let height = area.height.min(34);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled(
            "TechVerse Agent — keys and commands",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("Enter          send task"),
        Line::from("Shift+Enter    newline in prompt"),
        Line::from("Ctrl+K         command palette"),
        Line::from("Ctrl+P         sessions"),
        Line::from("Ctrl+T         tasks and plan"),
        Line::from("Ctrl+R         prompt history"),
        Line::from("Ctrl+L         clear transcript"),
        Line::from("?              this help"),
        Line::from("Ctrl+C         cancel a run / quit"),
        Line::from("Esc            cancel a running task / clear input"),
        Line::from("PgUp/PgDn      scroll conversation"),
        Line::from("Up/Down        prompt history"),
        Line::from(""),
        Line::from("/help          this help"),
        Line::from("/status        model, profile, workspace, session"),
        Line::from("/models        list models"),
        Line::from("/model <n|key|auto>  pin a model for the next task"),
        Line::from("/providers     list configured providers and models"),
        Line::from("/agents        list profiles, modes and model pins"),
        Line::from("/profile <name> switch the active agent profile"),
        Line::from("/agent-model <profile> <key|auto>  pin a profile model"),
        Line::from("/roles         list model roles (planner, coder, reviewer…)"),
        Line::from("/role <role> <key|auto>  set a role model"),
        Line::from("/skills        list discovered SKILL.md skills"),
        Line::from("/mcp           list MCP servers and connection status"),
        Line::from("/plan, /build  next task read-only or write mode"),
        Line::from("/tasks         durable plans and tasks"),
        Line::from("/context       context allocation of the last run"),
        Line::from("/compact       summarize the persisted session"),
        Line::from("/diff          working-tree diff summary"),
        Line::from("/checkpoints   recovery checkpoints for this session"),
        Line::from("/undo          preview file undo; /undo confirm applies it"),
        Line::from("/tools         list enabled tools"),
        Line::from("/sessions      recent persisted sessions"),
        Line::from("/resume <id>   load a persisted session"),
        Line::from("/export [path] write the transcript as Markdown"),
        Line::from("/clear         clear the visible transcript"),
        Line::from("/new           start a fresh session"),
        Line::from("/quit          leave the TUI"),
        Line::from(""),
        Line::from(Span::styled(
            "Tool actions always show an approval modal with the tool, risk, command and path.",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let modal = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(" Help "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn draw_approval(frame: &mut Frame<'_>, area: Rect, approval: &PendingApproval) {
    let width = area.width.min(84);
    let height = area.height.min(if approval.request.command.is_some() {
        10
    } else {
        9
    });
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let risk = match approval.request.risk {
        RiskLevel::Informational => ("informational", Color::Gray),
        RiskLevel::Normal => ("normal", Color::Green),
        RiskLevel::Elevated => ("elevated", Color::Yellow),
        RiskLevel::Destructive => ("DESTRUCTIVE", Color::Red),
        RiskLevel::Unknown => ("unknown", Color::Magenta),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Tool  ", Style::default().fg(Color::DarkGray)),
            Span::styled(&approval.request.tool, Style::default().fg(Color::Cyan)),
            Span::styled("   Risk  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                risk.0,
                Style::default().fg(risk.1).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(approval.request.summary.clone()),
    ];
    if let Some(command) = &approval.request.command {
        lines.push(Line::from(vec![
            Span::styled("command  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                tv_core::util::truncate_chars(command, 300),
                Style::default().fg(Color::LightYellow),
            ),
        ]));
    }
    if let Some(path) = &approval.request.path {
        lines.push(Line::from(vec![
            Span::styled("path     ", Style::default().fg(Color::DarkGray)),
            Span::raw(tv_core::util::truncate_chars(path, 300)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("y / Enter", Style::default().fg(Color::Green)),
        Span::raw(" approve   "),
        Span::styled("n / Esc", Style::default().fg(Color::Red)),
        Span::raw(" deny"),
    ]));
    let modal = Paragraph::new(lines)
        .alignment(Alignment::Left)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .title(" Approval required ")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn app() -> ChatApp {
        let home = PathBuf::from(".");
        let paths = Paths {
            home: home.clone(),
            config: home.join("config.toml"),
            data: home.clone(),
            cache: home.clone(),
            database: std::env::temp_dir().join(format!("tv-tui-test-{}.db", std::process::id())),
            credentials: home.join("credentials.enc"),
            skills: home.join("skills"),
            sessions: home.join("sessions"),
            recordings: home.join("recordings"),
        };
        let mut app = ChatApp::new(
            &Config::default(),
            paths.config.clone(),
            paths,
            PathBuf::from("."),
        );
        app.user("fix the parser");
        app.assistant("## Plan\n- inspect\n- patch\n\n```rust\nfn main() {}\n```");
        app.tool_result("✓ read_file\nsrc/main.rs", true);
        app
    }

    #[test]
    fn renders_supported_terminal_sizes() {
        for (width, height) in [(120, 40), (100, 30), (80, 24), (48, 12)] {
            let mut app = app();
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|frame| draw(frame, &mut app)).unwrap();
            let buffer = terminal.backend().buffer();
            let rendered = buffer
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(
                rendered.contains("TechVerse"),
                "header missing at {width}x{height}"
            );
            assert!(
                rendered.contains("Enter"),
                "footer missing at {width}x{height}"
            );
            if width >= 100 {
                assert!(
                    rendered.contains("SESSIONS"),
                    "sidebar missing at {width}x{height}"
                );
                assert!(
                    rendered.contains("Inspector"),
                    "inspector missing at {width}x{height}"
                );
            }
        }
    }

    fn color_hex(color: Color, fallback: &str) -> String {
        match color {
            Color::Black => "#0b0d10",
            Color::Cyan => "#38bdf8",
            Color::Green => "#34d399",
            Color::Yellow => "#fbbf24",
            Color::LightYellow => "#fde68a",
            Color::Red => "#f87171",
            Color::Gray => "#c9d3df",
            Color::DarkGray => "#6b7788",
            Color::White => "#f8fafc",
            _ => fallback,
        }
        .to_string()
    }

    #[test]
    fn writes_tui_snapshot_when_requested() {
        let Ok(path) = std::env::var("TV_TUI_SNAPSHOT") else {
            return;
        };
        let mut app = app();
        app.session = Some("6f1d2c3a-0000-4000-8000-000000000000".into());
        app.model = "qwen2.5-coder:7b".into();
        app.provider = "ollama".into();
        app.selected_model = Some("ollama/qwen2.5-coder:7b".into());
        app.tools = vec![
            "read_file".into(),
            "edit_file".into(),
            "apply_patch".into(),
            "run_command".into(),
            "lsp_diagnostics".into(),
            "update_plan".into(),
        ];
        app.agent_state = "executing".into();
        app.git_branch = "feature/durable-plans".into();
        app.mode = Some(AgentMode::Autonomous);
        app.last_context = ContextReport {
            used_tokens: 8_420,
            budget_tokens: 21_376,
            dropped_messages: 2,
            sections: [
                ("system".to_string(), 1_900u32),
                ("tools".to_string(), 2_100),
                ("history".to_string(), 4_420),
            ]
            .into_iter()
            .collect(),
        };
        app.last_tools = vec![
            "read_file".into(),
            "edit_file".into(),
            "lsp_diagnostics".into(),
        ];
        app.sessions = vec![
            (
                "6f1d2c3a".into(),
                "running".into(),
                "refactor the storage layer".into(),
            ),
            (
                "1a2b3c4d".into(),
                "completed".into(),
                "add durable checkpoints".into(),
            ),
        ];
        let mut plan = tv_core::models::Plan::new(
            "6f1d2c3a",
            "/repo/techverse-agent",
            "Make the harness resumable",
        );
        plan.tasks = vec![
            tv_core::models::PlanTask {
                id: "task-1".into(),
                title: "inspect runtime state".into(),
                description: String::new(),
                acceptance: vec![],
                dependencies: vec![],
                agent: None,
                files: vec![],
                status: tv_core::models::TaskStatus::Completed,
                notes: String::new(),
            },
            tv_core::models::PlanTask {
                id: "task-2".into(),
                title: "persist checkpoints".into(),
                description: String::new(),
                acceptance: vec![],
                dependencies: vec![],
                agent: None,
                files: vec![],
                status: tv_core::models::TaskStatus::InProgress,
                notes: String::new(),
            },
        ];
        app.plan = Some(plan);
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut html = String::from(
            "<html><body style=\"margin:0;background:#0b0d10\"><pre style=\"margin:0;padding:12px;background:#0b0d10;color:#d8e0ea;font-family:'Cascadia Code','JetBrains Mono',monospace;font-size:13px;line-height:1.25;width:120ch\">",
        );
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                let style = cell.style();
                let fg = color_hex(style.fg.unwrap_or(Color::Reset), "#d8e0ea");
                let bg = color_hex(style.bg.unwrap_or(Color::Reset), "#0b0d10");
                let text = cell.symbol().replace('&', "&amp;").replace('<', "&lt;");
                html.push_str(&format!(
                    "<span style=\"color:{fg};background:{bg}\">{text}</span>"
                ));
            }
            html.push('\n');
        }
        html.push_str("</pre></body></html>");
        std::fs::write(path, html).unwrap();
    }

    #[test]
    fn summarizes_command_results_without_raw_json() {
        let text = summarize_tool_output(
            "run_command",
            r#"{"exit_code":0,"stdout":"hello\n","stderr":"","cwd":"C:/secret"}"#,
        );
        assert!(text.contains("exit 0"));
        assert!(text.contains("hello"));
        assert!(!text.contains("C:/secret"));
    }

    #[test]
    fn renders_help_palette_and_approval_overlays() {
        let mut app = app();
        app.show_help = true;
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        app.show_help = false;
        app.palette = Some(Palette {
            index: 1,
            filter: String::new(),
        });
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        app.palette = None;
        let (reply, _wait) = oneshot::channel();
        app.approval = Some(PendingApproval {
            request: ApprovalRequest {
                tool: "run_command".into(),
                summary: "run_command echo hi".into(),
                risk: RiskLevel::Normal,
                command: Some("echo hi".into()),
                path: None,
            },
            reply,
        });
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
    }
}
