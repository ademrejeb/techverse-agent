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
    AgentMode, ContextReport, Plan, RiskLevel, Role, RunReport, SessionState, Usage,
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
    fn new(config: &Config, paths: Paths, workspace: PathBuf) -> Self {
        let models = config
            .models
            .iter()
            .map(|model| format!("{}/{}", model.provider, model.id))
            .collect();
        let mut app = Self {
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
        self.refresh_workspace_state();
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
                "profile={}  model={}  session={}  workspace={}  tools={}  status={}",
                self.profile,
                self.selected_model.as_deref().unwrap_or("auto"),
                self.session.as_deref().unwrap_or("new"),
                self.workspace.display(),
                self.tools.len(),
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

pub async fn run(config: Config, paths: Paths, workspace: PathBuf) -> TvResult<()> {
    if !io::stdout().is_terminal() {
        return Err(TvError::Config(
            "the TUI requires an interactive terminal".into(),
        ));
    }
    let (approval_tx, approval_rx) = mpsc::unbounded_channel();
    let approver = Arc::new(TuiApprover { tx: approval_tx });
    let runtime = AgentRuntime::new(RuntimeOptions {
        config: config.clone(),
        paths: paths.clone(),
        workspace: workspace.clone(),
        profile: config.default_profile.clone(),
        approver,
    })
    .await?;

    let mut app = ChatApp::new(&config, paths.clone(), workspace);
    app.refresh_runtime(&runtime);
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = event_loop(&mut terminal, &mut app, &runtime, approval_rx).await;
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut ChatApp,
    runtime: &AgentRuntime,
    mut approvals: mpsc::UnboundedReceiver<ApprovalEnvelope>,
) -> TvResult<()> {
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
        if let Some(command) = app.pending_command.take() {
            app.execute_command(runtime, &command).await;
            continue;
        }
        if let Some(task) = app.pending_task.take() {
            run_task(terminal, app, runtime, &mut approvals, task).await?;
            continue;
        }
        if let Ok(envelope) = approvals.try_recv() {
            app.enqueue_approval(envelope);
            continue;
        }
        tokio::select! {
            Some(envelope) = approvals.recv() => app.enqueue_approval(envelope),
            _ = tokio::time::sleep(Duration::from_millis(16)) => {}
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
    let height = area.height.min(26);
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
        let mut app = ChatApp::new(&Config::default(), paths, PathBuf::from("."));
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
