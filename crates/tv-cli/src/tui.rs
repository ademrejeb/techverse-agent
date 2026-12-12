use std::io::{self, IsTerminal};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Tabs};
use ratatui::{Frame, Terminal};

use tv_core::config::Config;
use tv_core::models::RunReport;
use tv_core::{Paths, TvResult};
use tv_integrations::{IntegrationStatus, Integrations};
use tv_memory::MemoryStore;

struct Dashboard {
    config: Config,
    paths: Paths,
    runs: Vec<RunReport>,
    integrations: Vec<IntegrationStatus>,
    memory_records: u64,
    tab: usize,
    status: String,
}

impl Dashboard {
    fn load(config: Config, paths: Paths) -> TvResult<Self> {
        let memory = MemoryStore::open(&paths.database)?;
        let runs = memory.list_runs(100)?;
        let memory_records = memory.count_memories()?;
        let integrations = Integrations::from_config(&config.integrations).statuses();
        Ok(Self {
            config,
            paths,
            runs,
            integrations,
            memory_records,
            tab: 0,
            status: "q quit | 1-4 tabs | r refresh".into(),
        })
    }

    fn refresh(&mut self) {
        match Self::load(self.config.clone(), self.paths.clone()) {
            Ok(next) => {
                self.runs = next.runs;
                self.integrations = next.integrations;
                self.memory_records = next.memory_records;
                self.status = "refreshed".into();
            }
            Err(error) => self.status = format!("refresh failed: {error}"),
        }
    }
}

pub fn run(config: Config, paths: Paths) -> TvResult<()> {
    if !io::stdout().is_terminal() {
        return Err(tv_core::TvError::Config(
            "the TUI requires an interactive terminal".into(),
        ));
    }
    let mut dashboard = Dashboard::load(config, paths)?;
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = event_loop(&mut terminal, &mut dashboard);
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    dashboard: &mut Dashboard,
) -> TvResult<()> {
    loop {
        terminal.draw(|frame| draw(frame, dashboard))?;
        if event::poll(Duration::from_millis(250))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('1') => dashboard.tab = 0,
                    KeyCode::Char('2') => dashboard.tab = 1,
                    KeyCode::Char('3') => dashboard.tab = 2,
                    KeyCode::Char('4') => dashboard.tab = 3,
                    KeyCode::Char('r') => dashboard.refresh(),
                    KeyCode::Char('?') => {
                        dashboard.status =
                            "1 Overview | 2 Runs | 3 Models | 4 Integrations | r refresh | q quit"
                                .into()
                    }
                    _ => {}
                }
            }
        }
    }
}

fn draw(frame: &mut Frame<'_>, dashboard: &Dashboard) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .split(area);
    let tabs = Tabs::new(vec!["Overview", "Runs", "Models", "Integrations"])
        .select(dashboard.tab)
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" TechVerse agent "),
        );
    frame.render_widget(tabs, chunks[0]);
    match dashboard.tab {
        0 => draw_overview(frame, dashboard, chunks[1]),
        1 => draw_runs(frame, dashboard, chunks[1]),
        2 => draw_models(frame, dashboard, chunks[1]),
        _ => draw_integrations(frame, dashboard, chunks[1]),
    }
    let footer = Paragraph::new(Line::from(vec![
        Span::styled("q", Style::default().fg(Color::Cyan)),
        Span::raw(" quit  "),
        Span::styled("r", Style::default().fg(Color::Cyan)),
        Span::raw(" refresh  "),
        Span::styled("1-4", Style::default().fg(Color::Cyan)),
        Span::raw(" tabs   "),
        Span::raw(&dashboard.status),
    ]))
    .block(Block::default().borders(Borders::TOP));
    frame.render_widget(footer, chunks[2]);
}

fn draw_overview(frame: &mut Frame<'_>, dashboard: &Dashboard, area: ratatui::layout::Rect) {
    let lines = vec![
        Line::from(format!("Version: {}", tv_core::VERSION)),
        Line::from(format!(
            "Default profile: {}",
            dashboard.config.default_profile
        )),
        Line::from(format!("Providers: {}", dashboard.config.providers.len())),
        Line::from(format!("Models: {}", dashboard.config.models.len())),
        Line::from(format!("Memory records: {}", dashboard.memory_records)),
        Line::from(format!("Runs: {}", dashboard.runs.len())),
        Line::from(format!("Data: {}", dashboard.paths.data.display())),
        Line::from(""),
        Line::from("Run a task: tv run \"...\"   Plan: tv plan \"...\"   API: tv serve"),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Overview ")),
        area,
    );
}

fn draw_runs(frame: &mut Frame<'_>, dashboard: &Dashboard, area: ratatui::layout::Rect) {
    let items: Vec<ListItem> = dashboard
        .runs
        .iter()
        .map(|run| {
            ListItem::new(Line::from(format!(
                "{:<12} {:<20} {:<30} {}",
                run.status,
                format!("{}/{}", run.provider, run.model),
                tv_core::util::truncate_chars(&run.task, 30),
                run.started_at.format("%Y-%m-%d %H:%M")
            )))
        })
        .collect();
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Recent runs "),
    );
    frame.render_widget(list, area);
}

fn draw_models(frame: &mut Frame<'_>, dashboard: &Dashboard, area: ratatui::layout::Rect) {
    let items: Vec<ListItem> = dashboard
        .config
        .models
        .iter()
        .map(|model| {
            ListItem::new(Line::from(format!(
                "{:<24} {:<36} ctx={:<8} tools={} local={}",
                model.provider, model.id, model.context_window, model.tools, model.local
            )))
        })
        .collect();
    frame.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Model registry "),
        ),
        area,
    );
}

fn draw_integrations(frame: &mut Frame<'_>, dashboard: &Dashboard, area: ratatui::layout::Rect) {
    let items: Vec<ListItem> = dashboard
        .integrations
        .iter()
        .map(|status| {
            ListItem::new(Line::from(format!(
                "{:<18} {:<10} {}",
                status.name,
                if status.available {
                    "ready"
                } else {
                    "unavailable"
                },
                status.detail
            )))
        })
        .collect();
    frame.render_widget(
        List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Ecosystem adapters "),
        ),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn dashboard_renders_overview_without_a_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(temp.path());
        paths.ensure().unwrap();
        let dashboard = Dashboard::load(Config::default(), paths).unwrap();
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, &dashboard)).unwrap();
        let buffer = terminal.backend().buffer();
        let text = buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("TechVerse agent"));
        assert!(text.contains("Overview"));
    }
}
