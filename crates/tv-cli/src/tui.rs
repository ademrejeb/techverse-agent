use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::{mpsc, oneshot};

use tv_core::config::Config;
use tv_core::models::{AgentMode, RiskLevel, RunReport, Usage};
use tv_core::{Paths, StreamEvent, TvError, TvResult};
use tv_runtime::{AgentRuntime, ApprovalRequest, Approver, RunOptions, RuntimeOptions};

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
}

struct ChatApp {
    messages: Vec<ChatMessage>,
    input: String,
    cursor: usize,
    profile: String,
    workspace: PathBuf,
    models: Vec<String>,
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
    approval: Option<PendingApproval>,
    live_assistant: Option<usize>,
    last_usage: Usage,
}

impl ChatApp {
    fn new(config: &Config, workspace: PathBuf) -> Self {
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
            approval: None,
            live_assistant: None,
            last_usage: Usage::default(),
        };
        app.system(
            "TechVerse Agent — interactive engineering session.\n\
             Type a task and press Enter. /help lists commands.",
        );
        app
    }

    fn system(&mut self, text: impl Into<String>) {
        self.messages.push(ChatMessage {
            role: ChatRole::System,
            text: text.into(),
        });
        self.follow = true;
    }

    fn user(&mut self, text: impl Into<String>) {
        self.messages.push(ChatMessage {
            role: ChatRole::User,
            text: text.into(),
        });
        self.follow = true;
    }

    fn tool(&mut self, text: impl Into<String>) {
        self.messages.push(ChatMessage {
            role: ChatRole::Tool,
            text: text.into(),
        });
        self.follow = true;
    }

    fn assistant(&mut self, text: impl Into<String>) -> usize {
        self.messages.push(ChatMessage {
            role: ChatRole::Assistant,
            text: text.into(),
        });
        self.follow = true;
        self.messages.len() - 1
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
        if text.starts_with('/') {
            self.command(&text);
            return;
        }
        self.user(text.clone());
        self.pending_task = Some(text);
    }

    fn command(&mut self, command: &str) {
        let name = command.split_whitespace().next().unwrap_or("");
        match name {
            "/quit" | "/exit" => self.quit = true,
            "/clear" => {
                self.messages.clear();
                self.system("Conversation cleared. Session context is still preserved.");
            }
            "/new" => {
                self.session = None;
                self.messages.clear();
                self.system("New session. The next task starts a fresh conversation.");
            }
            "/help" => self.system(
                "/help              this help\n\
                 /status            model, profile, workspace, session\n\
                 /models            configured models\n\
                 /model <id>        select a configured model for the next run\n\
                 /clear             clear the visible transcript\n\
                 /new               start a fresh session\n\
                 /quit              leave the TUI\n\n\
                 Enter send · Ctrl+C quit · Esc cancel a running task · PgUp/PgDn scroll",
            ),
            "/status" => self.system(format!(
                "profile={}  model={}/{}  session={}  workspace={}  status={}",
                self.profile,
                self.provider,
                self.model,
                self.session.as_deref().unwrap_or("new"),
                self.workspace.display(),
                self.status
            )),
            "/models" => {
                if self.models.is_empty() {
                    self.system("No models configured. Run `tv model discover` outside the TUI.");
                } else {
                    self.system(format!("Configured models:\n{}", self.models.join("\n")));
                }
            }
            _ => self.system(format!("Unknown command `{name}`. Use /help.")),
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if let Some(approval) = self.approval.as_mut() {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    let PendingApproval { reply, .. } = self.approval.take().unwrap();
                    let _ = reply.send(true);
                    self.status = "approved".into();
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    let PendingApproval { reply, .. } = self.approval.take().unwrap();
                    let _ = reply.send(false);
                    self.status = "denied".into();
                }
                _ => {
                    let _ = approval;
                }
            }
            return;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.busy {
            match key.code {
                KeyCode::Esc => {
                    self.cancel = true;
                    self.status = "cancelling".into();
                }
                KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(8),
                KeyCode::PageDown => self.scroll = self.scroll.saturating_add(8),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Enter => self.submit(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.move_left(),
            KeyCode::Right => self.move_right(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.len(),
            KeyCode::PageUp => {
                self.follow = false;
                self.scroll = self.scroll.saturating_sub(8);
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(8);
            }
            KeyCode::Esc => {
                self.input.clear();
                self.cursor = 0;
                self.status = "input cleared".into();
            }
            KeyCode::Char(c) => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                self.follow = true;
            }
            _ => {}
        }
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
            StreamEvent::Reasoning { .. } => {
                self.status = "thinking".into();
            }
            StreamEvent::ToolCall {
                name, arguments, ..
            } => {
                let args = serde_json::to_string(&arguments).unwrap_or_default();
                self.tool(format!("→ {name} {args}"));
                self.status = format!("tool: {name}");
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
        self.live_assistant = None;
        self.follow = true;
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

    let mut app = ChatApp::new(&config, workspace);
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
        terminal.draw(|frame| draw(frame, app))?;
        while event::poll(Duration::from_millis(0))? {
            if let Event::Key(key) = event::read()? {
                app.handle_key(key);
            }
        }
        if app.quit {
            return Ok(());
        }
        if let Some(task) = app.pending_task.take() {
            run_task(terminal, app, runtime, &mut approvals, task).await?;
            continue;
        }
        if let Ok(envelope) = approvals.try_recv() {
            app.approval = Some(PendingApproval {
                request: envelope.request,
                reply: envelope.reply,
            });
            continue;
        }
        tokio::select! {
            Some(envelope) = approvals.recv() => {
                app.approval = Some(PendingApproval {
                    request: envelope.request,
                    reply: envelope.reply,
                });
            }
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
    options.session_id = app.session.clone();
    options.mode = Some(AgentMode::Autonomous);
    options.stream_sink = Some(stream_tx);
    let mut future = Box::pin(runtime.run(options));
    app.busy = true;
    app.cancel = false;
    app.live_assistant = Some(app.assistant(""));
    app.status = "working".into();

    loop {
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
            app.system("Cancelled by user.");
            app.busy = false;
            app.live_assistant = None;
            app.cancel = false;
            return Ok(());
        }
        while let Ok(envelope) = approvals.try_recv() {
            app.approval = Some(PendingApproval {
                request: envelope.request,
                reply: envelope.reply,
            });
        }
        while let Ok(event) = stream_rx.try_recv() {
            app.stream_event(event);
        }
        tokio::select! {
            result = &mut future => {
                app.finish(result);
                break;
            }
            Some(event) = stream_rx.recv() => {
                app.stream_event(event);
            }
            Some(envelope) = approvals.recv() => {
                app.approval = Some(PendingApproval {
                    request: envelope.request,
                    reply: envelope.reply,
                });
            }
            _ = tokio::time::sleep(Duration::from_millis(16)) => {}
        }
    }
    Ok(())
}

fn draw(frame: &mut Frame<'_>, app: &mut ChatApp) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    let header = Line::from(vec![
        Span::styled(
            " TechVerse Agent ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  profile={}  model={}/{}  session={}",
            app.profile,
            app.provider,
            app.model,
            app.session.as_deref().unwrap_or("new")
        )),
    ]);
    frame.render_widget(
        Paragraph::new(header).style(Style::default().fg(Color::Gray)),
        chunks[0],
    );

    let mut lines: Vec<Line> = Vec::new();
    for message in &app.messages {
        let (label, color) = match message.role {
            ChatRole::User => ("you", Color::Cyan),
            ChatRole::Assistant => ("agent", Color::Green),
            ChatRole::Tool => ("tool", Color::Yellow),
            ChatRole::System => ("·", Color::DarkGray),
        };
        let mut first = true;
        for text_line in message.text.lines() {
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
        if first {
            lines.push(Line::from(Span::styled(
                format!("{label:>5} "),
                Style::default().fg(color),
            )));
        }
        lines.push(Line::from(""));
    }
    let viewport = chunks[1].height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(viewport) as u16;
    if app.follow {
        app.scroll = max_scroll;
    } else {
        app.scroll = app.scroll.min(max_scroll);
    }
    let conversation = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Conversation "),
        )
        .wrap(Wrap { trim: false })
        .scroll((app.scroll, 0));
    frame.render_widget(conversation, chunks[1]);

    let input = Paragraph::new(app.input.as_str())
        .block(Block::default().borders(Borders::ALL).title(if app.busy {
            " Agent is working… "
        } else {
            " Prompt "
        }))
        .wrap(Wrap { trim: false });
    frame.render_widget(input, chunks[2]);
    if !app.busy && app.approval.is_none() {
        let prefix = 2u16;
        let cursor_width = app.input[..app.cursor].chars().count() as u16;
        let x = chunks[2]
            .x
            .saturating_add(prefix)
            .saturating_add(cursor_width)
            .min(chunks[2].right().saturating_sub(2));
        let y = chunks[2].y.saturating_add(1);
        frame.set_cursor_position(Position { x, y });
    }

    let footer = Line::from(vec![
        Span::styled(" Enter", Style::default().fg(Color::Cyan)),
        Span::raw(" send  "),
        Span::styled("Ctrl+C", Style::default().fg(Color::Cyan)),
        Span::raw(" quit  "),
        Span::styled("Esc", Style::default().fg(Color::Cyan)),
        Span::raw(" cancel  "),
        Span::styled("PgUp/PgDn", Style::default().fg(Color::Cyan)),
        Span::raw(" scroll  "),
        Span::styled("/help", Style::default().fg(Color::Cyan)),
        Span::raw(format!("  {}", app.status)),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[3]);

    if let Some(approval) = &app.approval {
        draw_approval(frame, area, approval);
    }
}

fn draw_approval(frame: &mut Frame<'_>, area: Rect, approval: &PendingApproval) {
    let width = area.width.min(78);
    let height = 9.min(area.height);
    let popup = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let risk = match approval.request.risk {
        RiskLevel::Informational => "informational",
        RiskLevel::Normal => "normal",
        RiskLevel::Elevated => "elevated",
        RiskLevel::Destructive => "DESTRUCTIVE",
        RiskLevel::Unknown => "unknown",
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Tool  ", Style::default().fg(Color::DarkGray)),
            Span::styled(&approval.request.tool, Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("Risk  ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                risk,
                Style::default()
                    .fg(if matches!(approval.request.risk, RiskLevel::Destructive) {
                        Color::Red
                    } else {
                        Color::Yellow
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(approval.request.summary.clone()),
    ];
    if let Some(command) = &approval.request.command {
        lines.push(Line::from(vec![
            Span::styled("command  ", Style::default().fg(Color::DarkGray)),
            Span::raw(command.clone()),
        ]));
    }
    if let Some(path) = &approval.request.path {
        lines.push(Line::from(vec![
            Span::styled("path     ", Style::default().fg(Color::DarkGray)),
            Span::raw(path.clone()),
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
                .title(" Approval required ")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}
