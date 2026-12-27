mod args;
mod tui;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use clap::{CommandFactory, Parser};
use clap_complete::generate;
use serde::Serialize;
use serde_json::json;
use tracing_subscriber::EnvFilter;

use args::{
    AgentCommand, ChatArgs, Cli, Command, ConfigCommand, DiffArgs, LocalCommand, McpCommand,
    MemoryCommand, ModelCommand, PluginCommand, ProviderCommand, ReplayCommand, ResumeArgs,
    ReviewArgs, RunArgs, SkillCommand, TaskCommand, UndoArgs,
};
use tv_core::config::{ApprovalMode, Config, ModelConfig, ProviderConfig};
use tv_core::credentials::CredentialStore;
use tv_core::models::{AgentMode, ProviderKind, RunReport, SessionState};
use tv_core::{Paths, TvError, TvResult};
use tv_integrations::replay::{LocalRecorder, ReplayAdapter};
use tv_integrations::Integrations;
use tv_memory::MemoryStore;
use tv_providers::{catalog, config_from_discovered, find, Registry};
use tv_runtime::{
    AgentRuntime, ApprovalRequest, Approver, AutoApprover, RunOptions, RuntimeOptions,
    SkillRegistry,
};

#[tokio::main]
async fn main() -> ExitCode {
    // `sandboxrs-windows` validates AppContainer support by launching the
    // current executable as a probe helper. Handle those internal invocations
    // before clap so enabling `sandbox = "app-container"` cannot recurse into
    // the CLI or require a separate helper binary.
    if std::env::var_os("SANDBOXRS_ATTACKER").is_some()
        || std::env::var_os("SANDBOXRS_PROBE_SELF").is_some()
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("write") => {
                if let Some(path) = args.get(1) {
                    let allowed = std::fs::write(path, b"escape").is_ok();
                    return ExitCode::from(if allowed { 0 } else { 1 });
                }
                return ExitCode::from(1);
            }
            Some("sleep") => {
                std::thread::sleep(std::time::Duration::from_secs(1));
                return ExitCode::SUCCESS;
            }
            _ => return ExitCode::SUCCESS,
        }
    }
    let cli = Cli::parse();
    let interactive = cli.command.is_none() || matches!(cli.command, Some(Command::Tui));
    let tui_mode = interactive && !cli.json && std::io::stdout().is_terminal();
    init_tracing(tui_mode);
    match execute(cli).await {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing(quiet: bool) {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    if quiet {
        tracing_subscriber::fmt()
            .with_env_filter(filter())
            .with_target(false)
            .with_writer(std::io::sink)
            .compact()
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter())
            .with_target(false)
            .with_writer(std::io::stderr)
            .compact()
            .init();
    }
}

fn resolve_tui_target(cwd: &Path, target: Option<&str>) -> TvResult<(PathBuf, Option<String>)> {
    let Some(target) = target.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok((cwd.to_path_buf(), None));
    };
    let candidate = Path::new(target);
    if candidate.is_dir() {
        let workspace = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            cwd.join(candidate)
        };
        return Ok((workspace.canonicalize().unwrap_or(workspace), None));
    }
    if target.contains(['/', '\\']) && !candidate.exists() {
        return Err(TvError::Config(format!(
            "workspace directory `{target}` does not exist"
        )));
    }
    Ok((cwd.to_path_buf(), Some(target.to_string())))
}

async fn execute(cli: Cli) -> TvResult<i32> {
    let paths = Paths::resolve()?;
    paths.ensure()?;
    // A process that died mid-run leaves its session in a non-terminal state.
    // Five minutes protects a concurrently running agent from being marked.
    if let Ok(store) = MemoryStore::open(&paths.database) {
        if let Ok(recovered) = store.recover_interrupted_sessions(300) {
            if recovered > 0 && std::env::var("TV_DEBUG").is_ok() {
                eprintln!("recovered {recovered} interrupted session(s)");
            }
        }
    }
    let cwd = std::env::current_dir().map_err(|error| TvError::Config(error.to_string()))?;
    let config_path = cli.config.unwrap_or_else(|| paths.config.clone());
    let json = cli.json;
    let target = cli.target;
    let command = cli.command;
    let (tui_workspace, initial_task) = resolve_tui_target(&cwd, target.as_deref())?;

    match command {
        None => {
            let config = load_merged(&config_path, &tui_workspace)?;
            if !json && std::io::stdout().is_terminal() {
                tui::run(
                    config,
                    config_path.clone(),
                    paths,
                    tui_workspace,
                    initial_task,
                )
                .await?;
            } else {
                print_dashboard(&config, &paths, json)?;
            }
            Ok(0)
        }
        Some(Command::Init { force }) => {
            if force || !config_path.exists() {
                Config::default().save(&config_path)?;
                println!("wrote configuration to {}", config_path.display());
            } else {
                println!("configuration already exists at {}", config_path.display());
            }
            println!("data directory: {}", paths.data.display());
            println!("next: tv provider add ollama (or another provider), then tv model discover");
            Ok(0)
        }
        Some(Command::Doctor) => {
            let config = load_merged(&config_path, &cwd)?;
            doctor(&config, &paths, json)
        }
        Some(Command::Status) => {
            let config = load_merged(&config_path, &cwd)?;
            status(&config, &paths, json)
        }
        Some(Command::Provider { command }) => {
            provider_command(command, &config_path, &paths, json).await
        }
        Some(Command::Model { command }) => {
            model_command(command, &config_path, &paths, json).await
        }
        Some(Command::Agent { command }) => agent_command(command, &config_path, &cwd, json),
        Some(Command::Run(args)) => run_command(args, None, &config_path, &paths, &cwd, json).await,
        Some(Command::Tasks { command }) => task_command(command, &paths, &cwd, json),
        Some(Command::Tools) => {
            let tools = tv_runtime::ToolRegistry::builtin();
            let definitions = tools.definitions(&[]);
            if json {
                print_json(&definitions)?;
            } else {
                for tool in definitions {
                    println!("{:<20} {}", tool.name, tool.description);
                }
            }
            Ok(0)
        }
        Some(Command::Review(args)) => review_command(args, &config_path, &paths, &cwd, json).await,
        Some(Command::Diff(args)) => diff_command(args, &cwd).await,
        Some(Command::Undo(args)) => undo_command(args, &paths, &cwd),
        Some(Command::Resume(args)) => resume_command(args, &config_path, &paths, &cwd, json).await,
        Some(Command::Export { session, output }) => {
            export_command(session.as_deref(), output.as_deref(), &paths, json)
        }
        Some(Command::Hooks) => {
            let config = load_merged(&config_path, &cwd)?;
            if json {
                print_json(&config.hooks)?;
            } else if config.hooks.hooks.is_empty() {
                println!("no hooks configured (add [[hooks]] entries to config.toml)");
            } else {
                for hook in &config.hooks.hooks {
                    println!(
                        "{:<20} enabled={} failure={:?} timeout={}s  {}",
                        hook.event, hook.enabled, hook.failure, hook.timeout_seconds, hook.command
                    );
                }
            }
            Ok(0)
        }
        Some(Command::Plugins { command }) => plugin_command(command, &paths, json),
        Some(Command::Lsp) => {
            let config = load_merged(&config_path, &cwd)?;
            let report = tv_runtime::lsp::availability(&cwd, &config.lsp);
            if json {
                print_json(&report)?;
            } else {
                for (extension, server) in report {
                    println!("{extension:<5} {server}");
                }
            }
            Ok(0)
        }
        Some(Command::Restore {
            session,
            checkpoint,
        }) => restore_command(&session, checkpoint.as_deref(), &paths, json),
        Some(Command::Plan(args)) => {
            run_command(
                args,
                Some(AgentMode::Plan),
                &config_path,
                &paths,
                &cwd,
                json,
            )
            .await
        }
        Some(Command::Chat(args)) => chat_command(args, &config_path, &paths, &cwd).await,
        Some(Command::Skill { command }) => skill_command(command, &paths, json).await,
        Some(Command::Mcp { command }) => mcp_command(command, &config_path, &paths, json).await,
        Some(Command::Memory { command }) => {
            memory_command(command, &config_path, &paths, &cwd, json).await
        }
        Some(Command::Local { command }) => {
            let config = load_merged(&config_path, &cwd)?;
            local_command(command, &config, json)
        }
        Some(Command::Integrations { probe, query }) => {
            let config = load_merged(&config_path, &cwd)?;
            integrations_command(&config, probe, query.as_deref(), &cwd, json).await
        }
        Some(Command::Replay { command }) => {
            replay_command(command, &config_path, &paths, json).await
        }
        Some(Command::Config { command }) => config_command(command, &config_path, &cwd, json),
        Some(Command::Trust { path }) => {
            let folder = path.unwrap_or(cwd);
            let folder = folder.canonicalize().map_err(|error| {
                TvError::Config(format!("cannot open {}: {error}", folder.display()))
            })?;
            let mut config = load_global(&config_path)?;
            if !config.is_trusted(&folder) {
                config.security.trusted_workspaces.push(folder.clone());
                config.save(&config_path)?;
            }
            println!(
                "trusted {}: its .tv.toml and plugins can now run commands",
                folder.display()
            );
            Ok(0)
        }
        Some(Command::Serve { allow_writes }) => {
            // Each run applies its own folder's settings, and the server saves
            // this config back, so start from the global one alone.
            let config = load_global(&config_path)?;
            tv_server::serve(config, config_path.clone(), paths, allow_writes).await?;
            Ok(0)
        }
        Some(Command::Eval { suite }) => {
            let config = load_merged(&config_path, &cwd)?;
            eval_command(&config, &paths, &cwd, suite.as_deref(), json).await
        }
        Some(Command::Tui) => {
            let config = load_merged(&config_path, &tui_workspace)?;
            tui::run(
                config,
                config_path.clone(),
                paths,
                tui_workspace,
                initial_task,
            )
            .await?;
            Ok(0)
        }
        Some(Command::SandboxExec {
            program,
            args,
            workspace,
            json: sandbox_json,
        }) => {
            let config = load_merged(&config_path, &cwd)?;
            let workspace = workspace.unwrap_or(cwd);
            let policy = tv_runtime::SandboxPolicy::from(&config.security);
            let output = tv_runtime::sandbox::run(
                &program,
                &args,
                &workspace,
                config.security.sandbox_cpu_seconds.max(1),
                &policy,
            )
            .await?;
            let value = json!({
                "program": program,
                "args": args,
                "backend": output.backend,
                "success": output.success,
                "exit_code": output.code,
                "stdout": output.stdout,
                "stderr": output.stderr,
            });
            if sandbox_json || json {
                print_json(&value)?;
            } else {
                println!("backend: {}", value["backend"]);
                println!("exit: {}", value["exit_code"]);
                print!("{}", output.stdout);
                eprint!("{}", output.stderr);
            }
            Ok(if output.success { 0 } else { 1 })
        }
        Some(Command::Completions { shell }) => {
            let mut command = Cli::command();
            generate(shell, &mut command, "tv", &mut std::io::stdout());
            Ok(0)
        }
    }
}

fn load_merged(path: &Path, workspace: &Path) -> TvResult<Config> {
    Config::ensure_default(path)?;
    Config::load_workspace(path, workspace)
}

fn load_global(path: &Path) -> TvResult<Config> {
    Config::ensure_default(path)?;
    Config::load(path)
}

fn print_json<T: Serialize>(value: &T) -> TvResult<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn print_dashboard(config: &Config, paths: &Paths, json_output: bool) -> TvResult<()> {
    let memory = MemoryStore::open(&paths.database).ok();
    let runs = memory
        .as_ref()
        .and_then(|store| store.list_runs(5).ok())
        .unwrap_or_default();
    let integrations = Integrations::from_config(&config.integrations);
    if json_output {
        return print_json(&json!({
            "version": tv_core::VERSION,
            "default_profile": config.default_profile,
            "models": config.models.len(),
            "providers": config.providers.len(),
            "runs": runs.len(),
            "integrations": integrations.statuses(),
        }));
    }
    println!("TechVerse agent {}", tv_core::VERSION);
    println!("config: {}", config.paths_display());
    println!(
        "profile: {} | providers: {} | models: {}",
        config.default_profile,
        config.providers.len(),
        config.models.len()
    );
    println!("memory runs: {}", runs.len());
    for status in integrations.statuses() {
        println!(
            "integration {}: {} ({})",
            status.name,
            if status.available {
                "ready"
            } else {
                "unavailable"
            },
            status.detail
        );
    }
    println!("\nnext: tv run \"describe the task\" | tv plan \"...\" | tv --help");
    Ok(())
}

trait ConfigDisplay {
    fn paths_display(&self) -> String;
}
impl ConfigDisplay for Config {
    fn paths_display(&self) -> String {
        Paths::resolve()
            .map(|paths| paths.config.display().to_string())
            .unwrap_or_else(|_| "unknown".into())
    }
}

async fn eval_command(
    config: &Config,
    paths: &Paths,
    workspace: &Path,
    suite: Option<&Path>,
    json_output: bool,
) -> TvResult<i32> {
    if let Some(suite) = suite {
        return eval_suite(config, paths, workspace, suite, json_output).await;
    }
    use tv_core::models::Message;
    use tv_core::policy::WorkspacePolicy;
    use tv_core::token::{build_context, ContextBudget, ContextInput};

    let mut checks = Vec::new();
    let config_ok = config.validate().is_ok();
    checks.push(json!({"name":"config_valid","ok":config_ok,"detail":"configuration and profile references validate"}));
    checks.push(json!({"name":"database_open","ok":MemoryStore::open(&paths.database).is_ok(),"detail":"local SQLite opens and initializes"}));

    let budget = ContextBudget {
        max_context: 4_000,
        target_utilization: 0.7,
        reserve_output: 400,
    };
    let context_ok = build_context(
        ContextInput {
            system: "system",
            history: &[Message::user("history")],
            task: Some("current task"),
            tools: &[],
            memories: &[],
        },
        &budget,
    )
    .map(|pack| {
        pack.messages
            .last()
            .is_some_and(|message| message.content == "current task")
    })
    .unwrap_or(false);
    checks.push(json!({"name":"context_preserves_task","ok":context_ok,"detail":"bounded context keeps the current task"}));

    let temp = std::env::temp_dir().join(format!("tv-eval-policy-{}", std::process::id()));
    std::fs::create_dir_all(&temp)?;
    let policy = WorkspacePolicy::new(&temp, tv_core::models::PermissionLevel::ReadOnly);
    let traversal_blocked = policy.ensure_read(Path::new("../escape")).is_err();
    let _ = std::fs::remove_dir_all(&temp);
    checks.push(json!({"name":"path_traversal_blocked","ok":traversal_blocked,"detail":"workspace policy rejects ../ escape"}));

    let redacted = tv_core::events::redact("OPENAI_API_KEY=sk-abcdefghijklmnop");
    checks.push(json!({"name":"secret_redaction","ok":!redacted.contains("sk-abcdefghijklmnop"),"detail":"common credential patterns are redacted"}));

    let tool_names = tv_runtime::ToolRegistry::builtin().names();
    checks.push(json!({"name":"tool_registry_nonempty","ok":tool_names.len() >= 10,"detail":format!("{} built-in tools", tool_names.len())}));

    let skill_registry = SkillRegistry::load_dirs(std::slice::from_ref(&paths.skills))?;
    checks.push(json!({"name":"skill_registry_loads","ok":true,"detail":format!("{} installed skill(s)", skill_registry.list().len())}));

    let passed = checks
        .iter()
        .filter(|check| check["ok"].as_bool().unwrap_or(false))
        .count();
    let total = checks.len();
    let ok = passed == total;
    if json_output {
        print_json(&json!({"passed": passed, "total": total, "ok": ok, "checks": checks}))?;
    } else {
        for check in &checks {
            println!(
                "{} {:<28} {}",
                if check["ok"].as_bool().unwrap_or(false) {
                    "PASS"
                } else {
                    "FAIL"
                },
                check["name"].as_str().unwrap_or(""),
                check["detail"].as_str().unwrap_or("")
            );
        }
        println!("\n{passed}/{total} checks passed");
    }
    Ok(if ok { 0 } else { 1 })
}

#[derive(Debug, serde::Deserialize)]
struct EvalSuite {
    cases: Vec<EvalCase>,
}

#[derive(Debug, serde::Deserialize)]
struct EvalCase {
    name: String,
    task: String,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    mode: Option<AgentMode>,
    #[serde(default)]
    workspace: Option<PathBuf>,
    #[serde(default)]
    verification_commands: Vec<String>,
    /// Copy the workspace to a temporary directory before running. The source
    /// fixture is never modified.
    #[serde(default)]
    isolate: bool,
    #[serde(default)]
    expect: EvalExpectation,
}

#[derive(Debug, serde::Deserialize)]
struct EvalExpectation {
    #[serde(default = "default_eval_status")]
    status: String,
    #[serde(default)]
    answer_contains: Vec<String>,
    #[serde(default)]
    min_tool_calls: u32,
    #[serde(default)]
    tool_names: Vec<String>,
    #[serde(default)]
    require_verification_success: bool,
    /// Assert file contents in the evaluated workspace.
    #[serde(default)]
    files_contain: Vec<FileExpectation>,
}

#[derive(Debug, serde::Deserialize)]
struct FileExpectation {
    path: PathBuf,
    contains: String,
}

fn default_eval_status() -> String {
    "completed".into()
}

impl Default for EvalExpectation {
    fn default() -> Self {
        Self {
            status: default_eval_status(),
            answer_contains: Vec::new(),
            min_tool_calls: 0,
            tool_names: Vec::new(),
            require_verification_success: false,
            files_contain: Vec::new(),
        }
    }
}

fn copy_workspace(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(
            name.to_string_lossy().as_ref(),
            ".git" | "target" | "node_modules" | ".next" | "dist"
        ) {
            continue;
        }
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let target = destination.join(&name);
        if metadata.is_dir() {
            copy_workspace(&path, &target)?;
        } else if metadata.is_file() {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

async fn eval_suite(
    config: &Config,
    paths: &Paths,
    workspace: &Path,
    suite_path: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let text = std::fs::read_to_string(suite_path)?;
    let suite: EvalSuite = serde_json::from_str(&text)
        .map_err(|error| TvError::Config(format!("invalid eval suite: {error}")))?;
    let base = suite_path.parent().unwrap_or(workspace);
    let mut results = Vec::new();
    for case in suite.cases {
        let case_workspace = case
            .workspace
            .clone()
            .unwrap_or_else(|| workspace.to_path_buf());
        let mut case_workspace = if case_workspace.is_absolute() {
            case_workspace
        } else {
            base.join(case_workspace)
        };
        let _isolated = if case.isolate {
            match tempfile::tempdir() {
                Ok(temp) => {
                    if let Err(error) = copy_workspace(&case_workspace, temp.path()) {
                        results.push(json!({
                            "name": case.name,
                            "passed": false,
                            "error": format!("isolate workspace failed: {error}"),
                        }));
                        continue;
                    }
                    case_workspace = temp.path().to_path_buf();
                    Some(temp)
                }
                Err(error) => {
                    results.push(json!({
                        "name": case.name,
                        "passed": false,
                        "error": format!("isolate workspace failed: {error}"),
                    }));
                    continue;
                }
            }
        } else {
            None
        };
        let runtime = AgentRuntime::new(RuntimeOptions {
            config: config.clone(),
            paths: paths.clone(),
            workspace: case_workspace.clone(),
            profile: case
                .profile
                .clone()
                .unwrap_or_else(|| config.default_profile.clone()),
            approver: Arc::new(AutoApprover { allow: true }),
        })
        .await;
        let runtime = match runtime {
            Ok(runtime) => runtime,
            Err(error) => {
                results.push(json!({
                    "name": case.name,
                    "passed": false,
                    "error": format!("runtime setup failed: {error}"),
                }));
                continue;
            }
        };
        let mut options = RunOptions::new(case.task.clone());
        options.mode = case.mode;
        options.verification_commands = case.verification_commands.clone();
        let report = runtime.run(options).await;
        let result = match report {
            Ok(report) => {
                let mut failures = Vec::new();
                if report.status != case.expect.status {
                    failures.push(format!(
                        "status {} != {}",
                        report.status, case.expect.status
                    ));
                }
                for expected in &case.expect.answer_contains {
                    if !report
                        .answer
                        .to_ascii_lowercase()
                        .contains(&expected.to_ascii_lowercase())
                    {
                        failures.push(format!("answer does not contain `{expected}`"));
                    }
                }
                if report.tool_calls < case.expect.min_tool_calls {
                    failures.push(format!(
                        "tool calls {} < {}",
                        report.tool_calls, case.expect.min_tool_calls
                    ));
                }
                for expected in &case.expect.tool_names {
                    if !report.tool_names.iter().any(|name| name == expected) {
                        failures.push(format!("tool `{expected}` was not used"));
                    }
                }
                if case.expect.require_verification_success
                    && (report.verification.is_empty()
                        || report.verification.iter().any(|item| !item.success))
                {
                    failures.push("verification did not succeed".into());
                }
                for file in &case.expect.files_contain {
                    let path = case_workspace.join(&file.path);
                    match std::fs::read_to_string(&path) {
                        Ok(text) if text.contains(&file.contains) => {}
                        Ok(_) => failures.push(format!(
                            "{} does not contain `{}`",
                            file.path.display(),
                            file.contains
                        )),
                        Err(error) => {
                            failures.push(format!("cannot read {}: {error}", file.path.display()))
                        }
                    }
                }
                json!({
                    "name": case.name,
                    "passed": failures.is_empty(),
                    "failures": failures,
                    "status": report.status,
                    "answer": report.answer,
                    "tool_calls": report.tool_calls,
                    "tool_names": report.tool_names,
                    "usage": report.usage,
                })
            }
            Err(error) => json!({
                "name": case.name,
                "passed": false,
                "error": error.to_string(),
            }),
        };
        results.push(result);
    }
    let passed = results
        .iter()
        .filter(|result| result["passed"].as_bool().unwrap_or(false))
        .count();
    let total = results.len();
    let ok = total > 0 && passed == total;
    if json_output {
        print_json(&json!({"passed": passed, "total": total, "ok": ok, "cases": results}))?;
    } else {
        for result in &results {
            println!(
                "{} {:<28} {}",
                if result["passed"].as_bool().unwrap_or(false) {
                    "PASS"
                } else {
                    "FAIL"
                },
                result["name"].as_str().unwrap_or("case"),
                result["failures"]
                    .as_array()
                    .map(|items| items
                        .iter()
                        .filter_map(|item| item.as_str())
                        .collect::<Vec<_>>()
                        .join("; "))
                    .unwrap_or_default()
            );
        }
        println!("\n{passed}/{total} eval case(s) passed");
    }
    Ok(if ok { 0 } else { 1 })
}

fn doctor(config: &Config, paths: &Paths, json_output: bool) -> TvResult<i32> {
    let validation = config.validate();
    let memory = MemoryStore::open(&paths.database);
    let integrations = Integrations::from_config(&config.integrations);
    let statuses = integrations.statuses();
    let provider_count = config
        .providers
        .values()
        .filter(|provider| provider.enabled)
        .count();
    let model_count = config.models.len();
    let credentials = paths.credentials.exists();
    let schema_version = memory
        .as_ref()
        .ok()
        .and_then(|store| store.schema_version().ok());
    let plans = memory
        .as_ref()
        .ok()
        .and_then(|store| store.list_plans(None, 100).ok())
        .map(|plans| plans.len())
        .unwrap_or(0);
    let lsp = tv_runtime::lsp::availability(&config.workspace_path(), &config.lsp);
    let checks = json!({
        "version": tv_core::VERSION,
        "config": config_path_display(paths),
        "config_valid": validation.is_ok(),
        "config_error": validation.as_ref().err().map(|error| error.to_string()),
        "data_dir": paths.data,
        "database": paths.database,
        "database_ok": memory.is_ok(),
        "credentials_file": credentials,
        "master_key_configured": Config::credentials_passphrase().is_some(),
        "providers_enabled": provider_count,
        "models": model_count,
        "model_roles": config.roles,
        "weak_local_models": config
            .models
            .iter()
            .filter(|model| model.local && model.context_window <= 16_384)
            .count(),
        "hooks": config.hooks.hooks.len(),
        "lsp": lsp,
        "schema_version": schema_version,
        "isolation_backends": tv_runtime::sandbox::backend_availability(),
        "plans": plans,
        "sandbox": config.security.sandbox,
        "sandbox_memory_mb": config.security.sandbox_memory_mb,
        "sandbox_cpu_seconds": config.security.sandbox_cpu_seconds,
        "embedding_provider": config.memory.embedding_provider,
        "embedding_model": config.memory.embedding_model,
        "integrations": statuses,
    });
    if json_output {
        print_json(&checks)?;
    } else {
        println!("TechVerse agent {}", tv_core::VERSION);
        println!("config valid: {}", checks["config_valid"]);
        if let Some(error) = checks["config_error"].as_str() {
            println!("config error: {error}");
        }
        println!("data: {}", paths.data.display());
        println!(
            "database: {} ({})",
            paths.database.display(),
            if checks["database_ok"].as_bool().unwrap_or(false) {
                "ok"
            } else {
                "failed"
            }
        );
        println!(
            "credentials: {} | master key: {}",
            credentials, checks["master_key_configured"]
        );
        println!("providers: {provider_count} | models: {model_count}");
        println!(
            "roles: {} | hooks: {} | plans: {} | schema: {:?}",
            if config.roles.is_empty() {
                "routing".to_string()
            } else {
                config
                    .roles
                    .iter()
                    .map(|(role, model)| format!("{role}={model}"))
                    .collect::<Vec<_>>()
                    .join(",")
            },
            config.hooks.hooks.len(),
            plans,
            schema_version
        );
        let backends = tv_runtime::sandbox::backend_availability();
        if !backends.is_empty() {
            println!(
                "isolation backends: {}",
                backends
                    .iter()
                    .map(|(name, usable, detail)| format!(
                        "{name}={}{}",
                        if *usable { "ready" } else { "unavailable" },
                        if detail.is_empty() {
                            String::new()
                        } else {
                            format!(" ({detail})")
                        }
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        println!(
            "lsp: {}",
            lsp.iter()
                .map(|(extension, server)| format!("{extension}={server}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        println!(
            "sandbox: {:?} (memory {} MB, CPU {}s, processes {}) | embeddings: {:?}/{:?}",
            config.security.sandbox,
            config.security.sandbox_memory_mb,
            config.security.sandbox_cpu_seconds,
            config.security.sandbox_max_processes,
            config.memory.embedding_provider,
            config.memory.embedding_model
        );
        for status in &statuses {
            println!(
                "integration {}: {} — {}",
                status.name,
                if status.available {
                    "ready"
                } else {
                    "unavailable"
                },
                status.detail
            );
        }
        if model_count == 0 {
            println!("next: tv provider add ollama && tv model discover");
        }
    }
    Ok(if validation.is_ok() && memory.is_ok() {
        0
    } else {
        1
    })
}

fn config_path_display(paths: &Paths) -> String {
    paths.config.display().to_string()
}

fn status(config: &Config, paths: &Paths, json_output: bool) -> TvResult<i32> {
    let memory = MemoryStore::open(&paths.database)?
        .with_ann_config(config.memory.ann_clusters, config.memory.ann_probe);
    let runs = memory.list_runs(10)?;
    let sessions = memory.list_sessions(10)?;
    let integrations = Integrations::from_config(&config.integrations);
    let usage = memory.usage_summary().ok();
    let plans = memory.list_plans(None, 20).unwrap_or_default();
    let value = json!({
        "version": tv_core::VERSION,
        "default_profile": config.default_profile,
        "providers": config.providers.keys().collect::<Vec<_>>(),
        "models": config.models,
        "memory_records": memory.count_memories()?,
        "runs": runs,
        "sessions": sessions,
        "integrations": integrations.statuses(),
        "mcp_servers": config.mcp_servers.keys().collect::<Vec<_>>(),
        "roles": config.roles,
        "usage": usage,
        "plans": plans,
        "schema_version": memory.schema_version().ok(),
    });
    if json_output {
        print_json(&value)?;
    } else {
        println!("default profile: {}", config.default_profile);
        println!(
            "providers: {}",
            config
                .providers
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!(
            "models: {}",
            config
                .models
                .iter()
                .map(|model| format!("{}/{}", model.provider, model.id))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!("memory records: {}", value["memory_records"]);
        if let Some(usage) = value["usage"].as_object() {
            println!(
                "usage: {} runs, {} in / {} out tokens, ${:.6}",
                usage
                    .get("runs")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                usage
                    .get("input_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                usage
                    .get("output_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                usage
                    .get("cost_usd")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0)
            );
        }
        println!("recent runs:");
        for run in &runs {
            println!(
                "  {}  {}  {}  {}",
                run.run_id,
                run.status,
                run.model,
                tv_core::util::truncate_chars(&run.task, 80)
            );
        }
        for status in integrations.statuses() {
            println!(
                "integration {}: {}",
                status.name,
                if status.available {
                    "ready"
                } else {
                    "unavailable"
                }
            );
        }
    }
    Ok(0)
}

async fn provider_command(
    command: ProviderCommand,
    config_path: &Path,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    match command {
        ProviderCommand::List => {
            let config = load_global(config_path)?;
            let mut rows = Vec::new();
            for (name, provider) in &config.providers {
                rows.push(json!({"name": name, "kind": provider.kind, "base_url": provider.base_url, "enabled": provider.enabled, "api_key_env": provider.api_key_env}));
            }
            if json_output {
                print_json(&json!({"providers": rows, "presets": catalog()}))?;
            } else {
                println!("configured providers:");
                for row in &rows {
                    println!(
                        "  {:<16} {:<10} {}",
                        row["name"].as_str().unwrap_or(""),
                        row["kind"].as_str().unwrap_or(""),
                        row["base_url"].as_str().unwrap_or("")
                    );
                }
                println!("\npresets:");
                for preset in catalog() {
                    println!("  {:<16} {:<40} {}", preset.id, preset.name, preset.notes);
                }
            }
            Ok(0)
        }
        ProviderCommand::Add {
            preset,
            name,
            base_url,
            kind,
            api_key_env,
            api_key,
            model,
            no_discover,
        } => {
            let mut config = load_global(config_path)?;
            let preset = preset.as_deref().and_then(find);
            let name = name
                .or_else(|| preset.as_ref().map(|preset| preset.id.to_string()))
                .unwrap_or_else(|| "custom".into());
            let kind = match kind.as_deref() {
                Some("anthropic") => ProviderKind::Anthropic,
                Some("ollama") => ProviderKind::Ollama,
                Some("custom") => ProviderKind::Custom,
                Some("openai") => ProviderKind::Openai,
                Some(other) => {
                    return Err(TvError::Config(format!("unknown provider kind `{other}`")))
                }
                None => preset
                    .as_ref()
                    .map(|preset| preset.kind)
                    .unwrap_or(ProviderKind::Openai),
            };
            let base_url = base_url
                .or_else(|| preset.as_ref().map(|preset| preset.base_url.to_string()))
                .ok_or_else(|| TvError::Config("provide --base-url or a known preset".into()))?;
            let api_key_env = api_key_env.or_else(|| {
                preset
                    .as_ref()
                    .and_then(|preset| preset.api_key_env)
                    .map(str::to_string)
            });
            let provider = ProviderConfig {
                kind,
                base_url,
                api_key_env,
                headers: Default::default(),
                organization: None,
                timeout_seconds: 120,
                enabled: true,
            };
            config.providers.insert(name.clone(), provider);
            if let Some(key) = api_key {
                let passphrase = Config::credentials_passphrase().ok_or_else(|| {
                    TvError::Config(
                        "set TV_MASTER_KEY or TV_PASSPHRASE before storing an API key".into(),
                    )
                })?;
                let mut store = CredentialStore::open(&paths.credentials, passphrase)?;
                store.set(&name, key)?;
                println!("stored encrypted credential for {name}");
            }
            config.save(config_path)?;
            if let Some(model) = model {
                if !config
                    .models
                    .iter()
                    .any(|item| item.provider == name && item.id == model)
                {
                    config.models.push(ModelConfig {
                        provider: name.clone(),
                        id: model.clone(),
                        display_name: model,
                        context_window: 32_000,
                        max_output_tokens: 4096,
                        tools: true,
                        structured_output: true,
                        vision: false,
                        local: matches!(kind, ProviderKind::Ollama),
                        ..Default::default()
                    });
                    config.save(config_path)?;
                }
            }
            if !no_discover {
                match Registry::from_config(&config, paths) {
                    Ok(registry) => match registry.provider(&name) {
                        Ok(provider) => match provider.list_models().await {
                            Ok(models) if !models.is_empty() => {
                                for discovered in models {
                                    if !config.models.iter().any(|item| item.provider == name && item.id == discovered.id) {
                                        config.models.push(config_from_discovered(&name, &discovered));
                                    }
                                }
                                config.save(config_path)?;
                                println!("discovered {} model(s) for {name}", config.models.iter().filter(|item| item.provider == name).count());
                            }
                            Ok(_) => println!("provider {name} returned no models; add one with --model or inspect the endpoint"),
                            Err(error) => println!("model discovery failed: {error}"),
                        },
                        Err(error) => println!("provider build failed: {error}"),
                    },
                    Err(error) => println!("model discovery skipped: {error}"),
                }
            }
            println!("provider {name} configured");
            Ok(0)
        }
        ProviderCommand::Test { name } => {
            let config = load_global(config_path)?;
            let registry = Registry::from_config(&config, paths)?;
            let result = registry.test(&name).await?;
            if json_output {
                print_json(&json!({"provider": name, "result": result}))?;
            } else {
                println!("{result}");
            }
            Ok(0)
        }
        ProviderCommand::Models { name } => {
            let config = load_global(config_path)?;
            let registry = Registry::from_config(&config, paths)?;
            let provider = registry.provider(&name)?;
            let models = provider.list_models().await?;
            if json_output {
                print_json(&models)?;
            } else {
                for model in models {
                    println!(
                        "{}/{}  context={}  tools={}",
                        model.provider, model.id, model.context_window, model.capabilities.tools
                    );
                }
            }
            Ok(0)
        }
        ProviderCommand::Remove { name } => {
            let mut config = load_global(config_path)?;
            if config.providers.remove(&name).is_none() {
                return Err(TvError::NotFound(format!("provider `{name}`")));
            }
            config.models.retain(|model| model.provider != name);
            config.save(config_path)?;
            println!("removed provider {name} and its configured models");
            Ok(0)
        }
    }
}

async fn model_command(
    command: ModelCommand,
    config_path: &Path,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    match command {
        ModelCommand::List => {
            let config = load_global(config_path)?;
            if json_output {
                print_json(&config.models)?;
            } else if config.models.is_empty() {
                println!(
                    "no models configured; run `tv provider add <preset>` and `tv model discover`"
                );
            } else {
                for model in &config.models {
                    println!(
                        "{:<24} {:<40} ctx={:<8} tools={} local={} cost={:?}/{:?}",
                        model.provider,
                        model.id,
                        model.context_window,
                        model.tools,
                        model.local,
                        model.input_cost_per_million,
                        model.output_cost_per_million
                    );
                }
            }
            Ok(0)
        }
        ModelCommand::Discover => {
            let mut config = load_global(config_path)?;
            let registry = Registry::from_config(&config, paths)?;
            let discoveries = registry.discover_models().await;
            let mut added = 0;
            for (provider, result) in discoveries {
                match result {
                    Ok(models) => {
                        for discovered in models {
                            if !config
                                .models
                                .iter()
                                .any(|item| item.provider == provider && item.id == discovered.id)
                            {
                                config
                                    .models
                                    .push(config_from_discovered(&provider, &discovered));
                                added += 1;
                            }
                        }
                    }
                    Err(error) => eprintln!("warning: {provider} model discovery failed: {error}"),
                }
            }
            config.save(config_path)?;
            println!("added {added} model(s); {} total", config.models.len());
            Ok(0)
        }
        ModelCommand::Inspect { key } => {
            let config = load_global(config_path)?;
            let model = config
                .models
                .iter()
                .find(|model| format!("{}/{}", model.provider, model.id) == key || model.id == key)
                .ok_or_else(|| TvError::NotFound(format!("model `{key}`")))?;
            if json_output {
                print_json(model)?;
            } else {
                println!("{}", toml::to_string_pretty(model)?);
            }
            Ok(0)
        }
    }
}

fn agent_command(
    command: AgentCommand,
    config_path: &Path,
    workspace: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let config = load_merged(config_path, workspace)?;
    match command {
        AgentCommand::List => {
            if json_output {
                print_json(&config.profiles)?;
            } else {
                for (name, profile) in &config.profiles {
                    println!(
                        "{:<14} {:<28} model={:?} mode={:?} tools={}",
                        name,
                        profile.description,
                        profile.model,
                        profile.mode,
                        profile.tools.len()
                    );
                }
            }
            Ok(0)
        }
        AgentCommand::Inspect { name } => {
            let profile = config
                .profiles
                .get(&name)
                .ok_or_else(|| TvError::NotFound(format!("agent profile `{name}`")))?;
            if json_output {
                print_json(profile)?;
            } else {
                println!("{}", toml::to_string_pretty(profile)?);
            }
            Ok(0)
        }
    }
}

async fn run_command(
    args: RunArgs,
    forced_mode: Option<AgentMode>,
    config_path: &Path,
    paths: &Paths,
    cwd: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let mut config = load_merged(config_path, cwd)?;
    let default_profile = config.default_profile.clone();
    let mut workspace = args.workspace.clone().unwrap_or_else(|| cwd.to_path_buf());
    if args.workspace.is_none() {
        if let Some(resume) = &args.resume {
            if let Ok(store) = MemoryStore::open(&paths.database) {
                if let Ok(Some(session)) = store.get_session(resume) {
                    let stored = PathBuf::from(&session.workspace);
                    if stored.is_dir() {
                        workspace = stored;
                    }
                }
            }
        }
    }
    if args.yes {
        config.execution.approval = ApprovalMode::Allow;
    }
    let approver: Arc<dyn Approver> = if args.yes {
        Arc::new(AutoApprover { allow: true })
    } else {
        Arc::new(CliApprover)
    };
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: paths.clone(),
        workspace,
        profile: args.profile.clone().unwrap_or(default_profile),
        approver,
    })
    .await?;
    let mut options = RunOptions::new(args.task.join(" "));
    options.mode = forced_mode.or_else(|| args.mode.map(AgentMode::from));
    options.model = args.model;
    options.session_id = args.session;
    options.resume = args.resume;
    options.verification_commands = args.verify;
    options.max_iterations = args.max_steps;
    options.plan_id = args.plan_id;
    if args.no_plan {
        options.auto_plan = Some(false);
    }
    let stream = args.stream && !json_output;
    let saw_delta = Arc::new(AtomicBool::new(false));
    let printer = if stream {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        options.stream_sink = Some(sender);
        let saw = saw_delta.clone();
        Some(tokio::spawn(async move {
            let mut stdout = std::io::stdout();
            while let Some(event) = receiver.recv().await {
                if let tv_core::StreamEvent::Delta { content } = event {
                    print!("{content}");
                    stdout.flush().ok();
                    saw.store(true, Ordering::Relaxed);
                }
            }
        }))
    } else {
        None
    };
    let report = runtime.run(options).await?;
    if let Some(printer) = printer {
        printer
            .await
            .map_err(|error| TvError::Config(error.to_string()))?;
        println!();
    }
    render_report(&report, json_output, saw_delta.load(Ordering::Relaxed))?;
    Ok(if report.status == "completed" { 0 } else { 1 })
}

async fn chat_command(
    args: ChatArgs,
    config_path: &Path,
    paths: &Paths,
    cwd: &Path,
) -> TvResult<i32> {
    let config = load_merged(config_path, cwd)?;
    let default_profile = config.default_profile.clone();
    let approver: Arc<dyn Approver> = if args.yes {
        Arc::new(AutoApprover { allow: true })
    } else {
        Arc::new(CliApprover)
    };
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: paths.clone(),
        workspace: args.workspace.clone().unwrap_or_else(|| cwd.to_path_buf()),
        profile: args.profile.unwrap_or(default_profile),
        approver,
    })
    .await?;
    let mut session = args.session;
    let mut selected_model: Option<String> = None;
    let mut mode: Option<AgentMode> = None;
    let mut last_context: Option<tv_core::models::ContextReport> = None;
    println!("TechVerse agent chat. /help for commands, /exit to quit.");
    loop {
        print!("\n> ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if std::io::stdin()
            .read_line(&mut line)
            .map_err(|error| TvError::Config(error.to_string()))?
            == 0
        {
            break;
        }
        let task = line.trim();
        if task.is_empty() {
            continue;
        }
        if let Some(command) = task.strip_prefix('/') {
            let (name, rest) = command
                .split_once(char::is_whitespace)
                .map(|(name, rest)| (name, rest.trim()))
                .unwrap_or((command, ""));
            match name {
                "exit" | "quit" => break,
                "help" => {
                    println!(
                        "/exit, /quit          leave chat\n\
                         /new                  start a new session\n\
                         /sessions             recent sessions\n\
                         /resume <id>          continue a session\n\
                         /model <key>          pin a model for this chat\n\
                         /models               list configured models\n\
                         /plan | /build        read-only plan or build mode for the next task\n\
                         /tasks                durable plans for this workspace\n\
                         /context              context usage of the last run\n\
                         /compact              summarize the current session\n\
                         /diff                 workspace Git diff\n\
                         /tools                tools available to this profile\n\
                         /skills               installed skills\n\
                         /mcp                  MCP server status\n\
                         /permissions          active security policy\n\
                         /export [path]        export the current session as JSON\n\
                         /doctor               configuration diagnostics\n\
                         /status               workspace, profile, session, model"
                    );
                }
                "new" => {
                    session = None;
                    println!("new session");
                }
                "sessions" => {
                    for item in runtime.sessions(20)? {
                        println!(
                            "{}  {}  {}  {}  {} msg",
                            item.id,
                            item.updated_at.to_rfc3339(),
                            item.status,
                            item.profile,
                            item.messages.len()
                        );
                    }
                }
                "resume" => {
                    if rest.is_empty() {
                        println!("usage: /resume <session-id>");
                    } else if runtime.session(rest)?.is_some() {
                        session = Some(rest.to_string());
                        println!("continuing session {rest}");
                    } else {
                        println!("session `{rest}` not found");
                    }
                }
                "model" => {
                    if rest.is_empty() {
                        println!(
                            "current model: {}",
                            selected_model.as_deref().unwrap_or("(routing)")
                        );
                    } else if runtime.models().iter().any(|model| {
                        model.key().eq_ignore_ascii_case(rest)
                            || model.id.eq_ignore_ascii_case(rest)
                            || format!("{}/{}", model.provider, model.id).eq_ignore_ascii_case(rest)
                    }) {
                        selected_model = Some(rest.to_string());
                        println!("pinned model {rest}");
                    } else {
                        println!("unknown model `{rest}`; use /models");
                    }
                }
                "models" => {
                    for model in runtime.models() {
                        println!(
                            "{:<45} ctx {:<7} tools={} local={}",
                            model.key(),
                            model.context_window,
                            model.capabilities.tools,
                            model.local
                        );
                    }
                }
                "plan" => {
                    mode = Some(AgentMode::Plan);
                    println!("next task runs read-only in plan mode");
                }
                "build" => {
                    mode = Some(AgentMode::Autonomous);
                    println!("next task runs in build mode");
                }
                "tasks" => {
                    let memory = MemoryStore::open(&paths.database)?;
                    let workspace = runtime.workspace().display().to_string();
                    let plans = memory.list_plans(Some(&workspace), 10)?;
                    if plans.is_empty() {
                        println!("no durable plans for this workspace");
                    }
                    for plan in plans {
                        println!(
                            "{} [{}] {} - {}",
                            plan.id,
                            plan.status.label(),
                            plan.completion_report(),
                            plan.goal
                        );
                        for task in &plan.tasks {
                            println!("  [{}] {} ({})", task.status.label(), task.title, task.id);
                        }
                    }
                }
                "context" => match &last_context {
                    Some(context) => println!(
                        "{}/{} tokens, {} dropped\n{}",
                        context.used_tokens,
                        context.budget_tokens,
                        context.dropped_messages,
                        context
                            .sections
                            .iter()
                            .map(|(name, tokens)| format!("{name}: {tokens}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                    None => println!("no run in this session yet"),
                },
                "compact" => match &session {
                    Some(id) => {
                        let (before, after) = runtime.compact_session(id).await?;
                        println!("compacted {before} messages into {after}");
                    }
                    None => println!("no persisted session to compact"),
                },
                "diff" => {
                    let output = tokio::process::Command::new("git")
                        .args(["diff", "--stat"])
                        .current_dir(runtime.workspace())
                        .output()
                        .await
                        .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
                    let text = String::from_utf8_lossy(&output.stdout);
                    println!(
                        "{}",
                        if text.trim().is_empty() {
                            "working tree is clean"
                        } else {
                            text.trim()
                        }
                    );
                }
                "tools" => {
                    let mut names = runtime.tool_names();
                    names.sort();
                    println!("{}", names.join("\n"));
                }
                "skills" => {
                    let registry = SkillRegistry::load_dirs(std::slice::from_ref(&paths.skills))?;
                    for skill in registry.list() {
                        println!("{:<24} {}", skill.name, skill.description);
                    }
                }
                "mcp" => {
                    if runtime.mcp_status().is_empty() {
                        println!("no MCP servers configured");
                    }
                    for (name, status) in runtime.mcp_status() {
                        println!("{name}: {status}");
                    }
                }
                "permissions" => {
                    println!("{}", toml::to_string_pretty(&runtime.config().security)?);
                }
                "export" => {
                    let memory = MemoryStore::open(&paths.database)?;
                    let payload = match &session {
                        Some(id) => serde_json::to_value(
                            memory
                                .get_session(id)?
                                .ok_or_else(|| TvError::NotFound(format!("session `{id}`")))?,
                        )?,
                        None => serde_json::to_value(memory.list_sessions(20)?)?,
                    };
                    let text = serde_json::to_string_pretty(&payload)?;
                    if rest.is_empty() {
                        println!("{text}");
                    } else {
                        std::fs::write(rest, text)?;
                        println!("exported to {rest}");
                    }
                }
                "doctor" => {
                    doctor(runtime.config(), paths, false)?;
                }
                "status" => {
                    println!(
                        "workspace: {}\nprofile: {}\nsession: {}\nmodel: {}\nmode: {}",
                        runtime.workspace().display(),
                        runtime.profile_name(),
                        session.as_deref().unwrap_or("(new)"),
                        selected_model.as_deref().unwrap_or("(routing)"),
                        mode.map(AgentMode::label).unwrap_or("default")
                    );
                }
                other => println!("unknown command `/{other}`; try /help"),
            }
            continue;
        }
        let mut options = RunOptions::new(task);
        options.session_id = session.clone();
        options.model = selected_model.clone();
        options.mode = mode;
        let report = runtime.run(options).await?;
        println!("\n{}", report.answer);
        if !report.verification.is_empty() {
            for verification in &report.verification {
                println!(
                    "verify {}: {}",
                    verification.command,
                    if verification.success { "ok" } else { "failed" }
                );
            }
        }
        for warning in &report.warnings {
            println!("warning: {warning}");
        }
        if report.status != "completed" {
            println!(
                "status: {} ({})",
                report.status,
                report.error.unwrap_or_default()
            );
        }
        last_context = Some(report.context.clone());
        session = Some(report.session_id);
        if mode == Some(AgentMode::Plan) {
            mode = None;
        }
    }
    Ok(0)
}

fn render_report(report: &RunReport, json_output: bool, streamed: bool) -> TvResult<()> {
    if json_output {
        return print_json(report);
    }
    println!("status: {}", report.status);
    println!("model: {}/{}", report.provider, report.model);
    println!(
        "iterations: {} | tool calls: {} | tokens: {} in / {} out",
        report.iterations, report.tool_calls, report.usage.input_tokens, report.usage.output_tokens
    );
    if let Some(cost) = report.usage.cost_usd {
        println!("estimated cost: ${cost:.6}");
    }
    println!(
        "context: {}/{} tokens, {} message(s) dropped",
        report.context.used_tokens, report.context.budget_tokens, report.context.dropped_messages
    );
    if !streamed {
        println!("\n{}", report.answer);
    }
    if !report.verification.is_empty() {
        println!("\nverification:");
        for verification in &report.verification {
            println!(
                "  {}: {} (exit {:?})",
                verification.command,
                if verification.success { "ok" } else { "FAILED" },
                verification.exit_code
            );
            if !verification.success {
                println!(
                    "{}",
                    tv_core::util::truncate_chars(&verification.output, 4000)
                );
            }
        }
    }
    if let Some(error) = &report.error {
        println!("\nerror: {error}");
    }
    Ok(())
}

fn plugin_command(
    command: Option<PluginCommand>,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    let root = paths.data.join("plugins");
    match command.unwrap_or(PluginCommand::List) {
        PluginCommand::List => {
            let registry = tv_runtime::PluginRegistry::discover(std::slice::from_ref(&root))?;
            if json_output {
                print_json(&registry.list())?;
            } else if registry.is_empty() {
                println!("no plugins installed; `tv plugins install <dir>`");
            } else {
                for plugin in registry.list() {
                    let manifest = &plugin.manifest;
                    println!(
                        "{:<20} {:<8} {:<4} {}",
                        manifest.name,
                        manifest.version,
                        if manifest.enabled { "on" } else { "off" },
                        if manifest.command.is_some() {
                            format!("stdio {}", manifest.command.as_deref().unwrap_or(""))
                        } else {
                            format!("http {}", manifest.url.as_deref().unwrap_or(""))
                        }
                    );
                    if !manifest.description.is_empty() {
                        println!("  {}", manifest.description);
                    }
                }
            }
            Ok(0)
        }
        PluginCommand::Install {
            source,
            git,
            reference,
            sha256,
            public_key,
            force,
        } => {
            std::fs::create_dir_all(&root)?;
            let installed = tv_runtime::plugins::install(
                &root,
                &tv_runtime::plugins::InstallOptions {
                    source,
                    git,
                    reference,
                    expected_sha256: sha256,
                    public_key,
                    force,
                },
            )?;
            if json_output {
                print_json(&installed)?;
            } else {
                println!(
                    "installed plugin {} at {}{}",
                    installed.name,
                    installed.directory.display(),
                    if installed.signed {
                        " (signature verified)"
                    } else {
                        ""
                    }
                );
            }
            Ok(0)
        }
        PluginCommand::Update { name } => {
            let updated = tv_runtime::plugins::update(&root, &name)?;
            if json_output {
                print_json(&updated)?;
            } else {
                println!(
                    "updated plugin {} at {}",
                    updated.name,
                    updated.directory.display()
                );
            }
            Ok(0)
        }
        PluginCommand::Remove { name, yes } => {
            if !yes {
                return Err(TvError::Config(
                    "plugin removal is destructive; pass --yes to delete the plugin directory"
                        .into(),
                ));
            }
            let directory = tv_runtime::plugins::remove(&root, &name)?;
            if json_output {
                print_json(&serde_json::json!({"removed": name, "directory": directory}))?;
            } else {
                println!("removed plugin {name} from {}", directory.display());
            }
            Ok(0)
        }
        PluginCommand::Validate {
            path,
            public_key,
            signature,
        } => {
            let manifest_path = if path.is_dir() {
                path.join("plugin.toml")
            } else {
                path.clone()
            };
            let bytes = std::fs::read(&manifest_path)?;
            let text = String::from_utf8(bytes.clone())
                .map_err(|_| TvError::Config("plugin.toml must be UTF-8".into()))?;
            let manifest: tv_runtime::PluginManifest = toml::from_str(&text)?;
            tv_runtime::plugins::validate_manifest(&manifest, &manifest_path)?;
            if let Some(ref public_key) = public_key {
                let signature_path = signature.unwrap_or_else(|| {
                    manifest_path
                        .parent()
                        .map(|parent| parent.join("plugin.toml.sig"))
                        .unwrap_or_else(|| PathBuf::from("plugin.toml.sig"))
                });
                let signature = std::fs::read_to_string(&signature_path)?;
                tv_runtime::plugins::verify_manifest_signature(
                    &bytes,
                    signature.trim(),
                    public_key,
                )?;
            }
            if json_output {
                print_json(&serde_json::json!({
                    "valid": true,
                    "manifest": manifest_path,
                    "name": manifest.name,
                    "signed": !public_key.is_none()
                }))?;
            } else {
                println!(
                    "plugin {} is valid{}",
                    manifest.name,
                    if public_key.is_some() {
                        " and its signature verified"
                    } else {
                        ""
                    }
                );
            }
            Ok(0)
        }
    }
}

fn task_command(
    command: TaskCommand,
    paths: &Paths,
    cwd: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let memory = MemoryStore::open(&paths.database)?;
    let workspace = cwd
        .canonicalize()
        .unwrap_or_else(|_| cwd.to_path_buf())
        .display()
        .to_string();
    match command {
        TaskCommand::List { all, limit } => {
            let plans = memory.list_plans(if all { None } else { Some(&workspace) }, limit)?;
            if json_output {
                print_json(&plans)?;
            } else if plans.is_empty() {
                println!("no durable plans for {workspace}");
            } else {
                for plan in plans {
                    println!(
                        "{}  [{}]  {}  ({} rev {})",
                        plan.id,
                        plan.status.label(),
                        plan.completion_report(),
                        plan.goal,
                        plan.revision
                    );
                }
            }
            Ok(0)
        }
        TaskCommand::Show { id } => {
            let plan = memory
                .get_plan(&id)?
                .ok_or_else(|| TvError::NotFound(format!("plan `{id}`")))?;
            if json_output {
                print_json(&plan)?;
            } else {
                println!(
                    "plan {} [{}] rev {}",
                    plan.id,
                    plan.status.label(),
                    plan.revision
                );
                println!("goal: {}", plan.goal);
                println!("workspace: {}", plan.workspace);
                println!("session: {}", plan.session_id);
                for task in &plan.tasks {
                    println!("\n[{}] {} ({})", task.status.label(), task.title, task.id);
                    if !task.description.is_empty() {
                        println!("  {}", task.description);
                    }
                    for acceptance in &task.acceptance {
                        println!("  acceptance: {acceptance}");
                    }
                    if !task.files.is_empty() {
                        println!("  files: {}", task.files.join(", "));
                    }
                    if !task.notes.is_empty() {
                        println!("  notes: {}", task.notes);
                    }
                }
            }
            Ok(0)
        }
        TaskCommand::Checkpoints { session, limit } => {
            let checkpoints = memory.list_checkpoints(&session, limit)?;
            if json_output {
                print_json(&checkpoints)?;
            } else if checkpoints.is_empty() {
                println!("no checkpoints for session {session}");
            } else {
                for checkpoint in checkpoints {
                    println!(
                        "{}  {}  state={}  plan={}  {} msgs",
                        checkpoint.id,
                        checkpoint.created_at.to_rfc3339(),
                        checkpoint.state.label(),
                        checkpoint.plan_id.as_deref().unwrap_or("-"),
                        checkpoint.conversation.len()
                    );
                }
            }
            Ok(0)
        }
    }
}

fn undo_command(args: UndoArgs, paths: &Paths, cwd: &Path) -> TvResult<i32> {
    let memory = MemoryStore::open(&paths.database)?;
    let workspace = args
        .workspace
        .clone()
        .unwrap_or_else(|| cwd.to_path_buf())
        .canonicalize()
        .unwrap_or_else(|_| cwd.to_path_buf());
    let run_id = match args.run {
        Some(run) => run,
        None => memory
            .latest_undoable_run(Some(&workspace.display().to_string()))?
            .ok_or_else(|| TvError::NotFound("no undoable file changes".into()))?,
    };
    let changes = memory.list_file_changes(&run_id, 10_000)?;
    if changes.is_empty() {
        return Err(TvError::NotFound(format!(
            "no file changes recorded for run `{run_id}`"
        )));
    }
    if args.list || !args.yes {
        println!("run {run_id}: {} recorded change(s)", changes.len());
        for change in &changes {
            println!(
                "  {:<12} {}  (before: {})",
                change.kind,
                change.path,
                if change.before_exists {
                    "restore"
                } else {
                    "delete"
                }
            );
        }
        if !args.yes {
            println!("preview only; run `tv undo --run {run_id} --yes` to apply");
        }
        return Ok(0);
    }
    let report = tv_runtime::journal::undo_run(&memory, &workspace, &run_id)?;
    println!(
        "undo {run_id}: {} restored, {} removed, {} skipped, {} conflict(s)",
        report.restored.len(),
        report.removed.len(),
        report.skipped.len(),
        report.conflicts.len()
    );
    for path in &report.restored {
        println!("  restored {path}");
    }
    for path in &report.removed {
        println!("  removed {path}");
    }
    if !report.conflicts.is_empty() {
        println!("conflicts (changed after the run; left untouched):");
        for path in &report.conflicts {
            println!("  {path}");
        }
    }
    Ok(if report.conflicts.is_empty() { 0 } else { 1 })
}

async fn diff_command(args: DiffArgs, cwd: &Path) -> TvResult<i32> {
    let workspace = args.workspace.clone().unwrap_or_else(|| cwd.to_path_buf());
    let mut command = tokio::process::Command::new("git");
    command.arg("diff");
    if let Some(base) = &args.base {
        if base.starts_with('-') || base.contains(char::is_whitespace) {
            return Err(TvError::Config(
                "--base must be a revision, not an option or shell fragment".into(),
            ));
        }
        command.arg(format!("{base}...HEAD"));
    }
    if let Some(path) = &args.path {
        if path.starts_with('-') {
            return Err(TvError::Config("--path must be a path".into()));
        }
        command.arg("--").arg(path);
    }
    let output = command
        .current_dir(&workspace)
        .output()
        .await
        .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
    if !output.status.success() {
        return Err(TvError::Tool(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let diff = String::from_utf8_lossy(&output.stdout);
    if diff.trim().is_empty() {
        println!("working tree is clean");
    } else {
        print!("{diff}");
    }
    Ok(0)
}

async fn review_command(
    args: ReviewArgs,
    config_path: &Path,
    paths: &Paths,
    cwd: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let workspace = args.workspace.clone().unwrap_or_else(|| cwd.to_path_buf());
    let mut command = tokio::process::Command::new("git");
    command.arg("diff");
    if let Some(base) = &args.base {
        if base.starts_with('-') || base.contains(char::is_whitespace) {
            return Err(TvError::Config(
                "--base must be a revision, not an option or shell fragment".into(),
            ));
        }
        command.arg(format!("{base}...HEAD"));
    }
    let output = command
        .current_dir(&workspace)
        .output()
        .await
        .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
    if !output.status.success() {
        return Err(TvError::Tool(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let mut diff = String::from_utf8_lossy(&output.stdout).to_string();
    if diff.trim().is_empty() && args.base.is_none() {
        let staged = tokio::process::Command::new("git")
            .args(["diff", "--staged"])
            .current_dir(&workspace)
            .output()
            .await
            .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
        diff = String::from_utf8_lossy(&staged.stdout).to_string();
    }
    if diff.trim().is_empty() {
        return Err(TvError::Tool(
            "no diff to review (working tree and index are clean)".into(),
        ));
    }
    let mut config = load_merged(config_path, &workspace)?;
    config.security.permission = tv_core::models::PermissionLevel::ReadOnly;
    config.execution.approval = ApprovalMode::Deny;
    config.execution.verification_commands.clear();
    let runtime = AgentRuntime::new(RuntimeOptions {
        config,
        paths: paths.clone(),
        workspace,
        profile: "reviewer".into(),
        approver: Arc::new(AutoApprover { allow: false }),
    })
    .await?;
    let task = format!(
        "Review this diff for correctness, regressions, security and missing tests. Report concrete findings with severity, confidence, file/line evidence and remediation. Do not modify files.\n\n```diff\n{}\n```",
        tv_core::util::truncate_chars(&diff, 180_000)
    );
    let mut options = RunOptions::new(task);
    options.mode = Some(AgentMode::Review);
    options.model = args.model;
    options.max_iterations = args.max_steps;
    let report = runtime.run(options).await?;
    render_report(&report, json_output, false)?;
    Ok(if report.status == "completed" { 0 } else { 1 })
}

async fn resume_command(
    args: ResumeArgs,
    config_path: &Path,
    paths: &Paths,
    cwd: &Path,
    json_output: bool,
) -> TvResult<i32> {
    run_command(
        RunArgs {
            task: Vec::new(),
            profile: None,
            model: args.model,
            mode: None,
            workspace: None,
            yes: args.yes,
            verify: Vec::new(),
            max_steps: args.max_steps,
            resume: Some(args.session),
            session: None,
            stream: false,
            plan_id: None,
            no_plan: false,
        },
        None,
        config_path,
        paths,
        cwd,
        json_output,
    )
    .await
}

fn export_command(
    session: Option<&str>,
    output: Option<&Path>,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    let memory = MemoryStore::open(&paths.database)?;
    let payload = match session {
        Some(id) => serde_json::to_value(
            memory
                .get_session(id)?
                .ok_or_else(|| TvError::NotFound(format!("session `{id}`")))?,
        )?,
        None => serde_json::to_value(memory.list_sessions(50)?)?,
    };
    let text = serde_json::to_string_pretty(&payload)?;
    match output {
        Some(path) => {
            std::fs::write(path, text)?;
            if !json_output {
                println!("exported to {}", path.display());
            } else {
                println!("{}", serde_json::json!({"exported": path}));
            }
        }
        None => println!("{text}"),
    }
    Ok(0)
}

fn restore_command(
    session: &str,
    checkpoint_id: Option<&str>,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    let memory = MemoryStore::open(&paths.database)?;
    let checkpoints = memory.list_checkpoints(session, 100)?;
    let checkpoint = match checkpoint_id {
        Some(id) => checkpoints
            .into_iter()
            .find(|checkpoint| checkpoint.id == id)
            .ok_or_else(|| TvError::NotFound(format!("checkpoint `{id}`")))?,
        None => checkpoints
            .into_iter()
            .next()
            .ok_or_else(|| TvError::NotFound(format!("checkpoint for session `{session}`")))?,
    };
    let existing = memory.get_session(session)?;
    let restored = SessionState {
        id: session.to_string(),
        workspace: checkpoint.workspace.clone(),
        profile: existing
            .as_ref()
            .map(|session| session.profile.clone())
            .unwrap_or_else(|| "engineer".into()),
        status: "interrupted".into(),
        created_at: existing
            .as_ref()
            .map(|session| session.created_at)
            .unwrap_or(checkpoint.created_at),
        updated_at: chrono::Utc::now(),
        messages: checkpoint.conversation.clone(),
    };
    memory.save_session(&restored)?;
    if json_output {
        print_json(&serde_json::json!({
            "session": session,
            "checkpoint": checkpoint.id,
            "messages": restored.messages.len(),
            "state": checkpoint.state.label(),
        }))?;
    } else {
        println!(
            "restored session {session} from checkpoint {} ({} messages); continue with `tv resume {session}`",
            checkpoint.id,
            restored.messages.len()
        );
    }
    Ok(0)
}

async fn skill_command(command: SkillCommand, paths: &Paths, json_output: bool) -> TvResult<i32> {
    let mut registry = SkillRegistry::load_dirs(std::slice::from_ref(&paths.skills))?;
    let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let workspace_registry =
        SkillRegistry::load_dirs(&tv_runtime::skills::workspace_skill_dirs(paths, &workspace))?;
    match command {
        SkillCommand::List => {
            if json_output {
                print_json(&workspace_registry.list())?;
            } else if workspace_registry.list().is_empty() {
                println!("no skills discovered in {}", workspace.display());
            } else {
                for skill in workspace_registry.list() {
                    println!(
                        "{:<24} {}",
                        skill.name,
                        tv_core::util::truncate_chars(&skill.description, 100)
                    );
                }
            }
            Ok(0)
        }
        SkillCommand::Install {
            source,
            git,
            reference,
            registry: registry_url,
            name,
            sha256,
            public_key,
        } => {
            if let Some(registry_url) = registry_url {
                let name = name.ok_or_else(|| {
                    TvError::Config("--name is required when installing from --registry".into())
                })?;
                let index = tv_runtime::skills::fetch_registry(&registry_url).await?;
                let entry = index
                    .skills
                    .iter()
                    .find(|entry| entry.name == name)
                    .cloned()
                    .ok_or_else(|| TvError::NotFound(format!("registry skill `{name}`")))?;
                let git = if entry.git.trim().is_empty() {
                    return Err(TvError::Config(format!(
                        "registry skill `{name}` has no git URL"
                    )));
                } else {
                    entry.git.clone()
                };
                let reference = if entry.reference.trim().is_empty() {
                    reference.clone()
                } else {
                    entry.reference.clone()
                };
                let installed = registry.install_git(&git, &reference, &paths.skills)?;
                let skill = installed
                    .iter()
                    .find(|skill| skill.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        TvError::NotFound(format!("skill `{name}` not found after install"))
                    })?;
                let expected = sha256.or_else(|| entry.sha256.clone());
                if let Some(expected) = &expected {
                    if !registry.verify_skill_sha256(&name, expected)? {
                        registry.remove(&name)?;
                        return Err(TvError::Config(format!(
                            "skill `{name}` failed SHA-256 integrity verification"
                        )));
                    }
                }
                if entry.signature.is_some() || index.public_key.is_some() {
                    let expected = expected.as_deref().ok_or_else(|| {
                        TvError::Config(format!(
                            "signed skill `{name}` requires a SHA-256 pin/registry hash"
                        ))
                    })?;
                    if let Err(error) = index.verify_entry(&entry, expected, public_key.as_deref())
                    {
                        registry.remove(&name)?;
                        return Err(error);
                    }
                }
                if json_output {
                    print_json(&skill)?;
                } else {
                    println!(
                        "installed registry skill `{}` from {git} at {}",
                        skill.name,
                        skill.path.display()
                    );
                }
            } else if let Some(url) = git {
                let installed = registry.install_git(&url, &reference, &paths.skills)?;
                if json_output {
                    print_json(&installed)?;
                } else {
                    for skill in installed {
                        println!(
                            "installed skill `{}` from {url} at {}",
                            skill.name,
                            skill.path.display()
                        );
                    }
                }
            } else {
                let source = source.ok_or_else(|| {
                    TvError::Config("provide a local source path or --git <url>".into())
                })?;
                let skill = registry.install_local(&source, &paths.skills)?;
                if json_output {
                    print_json(&skill)?;
                } else {
                    println!(
                        "installed skill `{}` at {}",
                        skill.name,
                        skill.path.display()
                    );
                }
            }
            Ok(0)
        }
        SkillCommand::Remove { name } => {
            if registry.remove(&name)? {
                println!("removed skill `{name}`");
            } else {
                println!("skill `{name}` not installed");
            }
            Ok(0)
        }
        SkillCommand::Inspect { name } => {
            let skill = workspace_registry
                .get(&name)
                .ok_or_else(|| TvError::NotFound(format!("skill `{name}`")))?;
            if json_output {
                print_json(skill)?;
            } else {
                println!(
                    "# {}\n\n{}\n\n{}",
                    skill.name, skill.description, skill.body
                );
            }
            Ok(0)
        }
        SkillCommand::Update { name } => {
            let skill = registry.update_git(&name, &paths.skills)?;
            if json_output {
                print_json(&skill)?;
            } else {
                println!("updated skill `{}` at {}", skill.name, skill.path.display());
            }
            Ok(0)
        }
        SkillCommand::Search {
            query,
            registry: registry_url,
        } => {
            let needle = query.to_ascii_lowercase();
            if let Some(registry_url) = registry_url {
                let index = tv_runtime::skills::fetch_registry(&registry_url).await?;
                let matches: Vec<_> = index
                    .skills
                    .iter()
                    .filter(|entry| {
                        entry.name.to_ascii_lowercase().contains(&needle)
                            || entry.description.to_ascii_lowercase().contains(&needle)
                    })
                    .collect();
                if json_output {
                    print_json(&matches)?;
                } else if matches.is_empty() {
                    println!("no registry skill matches `{query}`");
                } else {
                    for entry in matches {
                        println!(
                            "{:<24} {}  git={} ref={}",
                            entry.name, entry.description, entry.git, entry.reference
                        );
                    }
                }
                return Ok(0);
            }
            let matches: Vec<_> = workspace_registry
                .list()
                .iter()
                .filter(|skill| {
                    skill.name.to_ascii_lowercase().contains(&needle)
                        || skill.description.to_ascii_lowercase().contains(&needle)
                        || skill.body.to_ascii_lowercase().contains(&needle)
                })
                .collect();
            if json_output {
                print_json(&matches)?;
            } else if matches.is_empty() {
                println!("no installed skill matches `{query}`");
            } else {
                for skill in matches {
                    println!("{:<24} {}", skill.name, skill.description);
                }
            }
            Ok(0)
        }
        SkillCommand::Validate { path } => {
            let skill = tv_runtime::skills::parse_skill(&path, "validation")?;
            println!("valid skill: {} — {}", skill.name, skill.description);
            Ok(0)
        }
    }
}

async fn mcp_command(
    command: McpCommand,
    config_path: &Path,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    let mut config = load_global(config_path)?;
    match command {
        McpCommand::List => {
            if json_output {
                print_json(&config.mcp_servers)?;
            } else if config.mcp_servers.is_empty() {
                println!("no MCP servers configured");
            } else {
                for (name, server) in &config.mcp_servers {
                    println!(
                        "{:<16} transport={} command={:?} url={:?} oauth={} enabled={}",
                        name,
                        server.transport,
                        server.command,
                        server.url,
                        server.oauth.is_some(),
                        server.enabled
                    );
                }
            }
            Ok(0)
        }
        McpCommand::Add {
            name,
            command,
            args,
            url,
            oauth_token_url,
            oauth_client_id,
            oauth_client_secret_env,
            oauth_scopes,
        } => {
            if command.is_none() && url.is_none() {
                return Err(TvError::Config(
                    "provide --command for stdio or --url for HTTP".into(),
                ));
            }
            let transport = if command.is_some() { "stdio" } else { "http" };
            config.mcp_servers.insert(
                name.clone(),
                tv_core::config::McpServerConfig {
                    transport: transport.into(),
                    command,
                    args,
                    url,
                    headers: Default::default(),
                    oauth: match (oauth_token_url, oauth_client_id) {
                        (Some(token_url), Some(client_id)) => {
                            Some(tv_core::config::McpOAuthConfig {
                                token_url,
                                client_id,
                                client_secret_env: oauth_client_secret_env,
                                scopes: oauth_scopes,
                                audience: None,
                            })
                        }
                        (None, None) => None,
                        _ => {
                            return Err(TvError::Config(
                                "--oauth-token-url and --oauth-client-id must be provided together"
                                    .into(),
                            ))
                        }
                    },
                    enabled: true,
                },
            );
            config.save(config_path)?;
            println!("configured MCP server {name}");
            let _ = paths;
            Ok(0)
        }
        McpCommand::Remove { name } => {
            if config.mcp_servers.remove(&name).is_none() {
                return Err(TvError::NotFound(format!("MCP server `{name}`")));
            }
            config.save(config_path)?;
            println!("removed MCP server {name}");
            Ok(0)
        }
        McpCommand::Test { name } => {
            let server = config
                .mcp_servers
                .get(&name)
                .cloned()
                .ok_or_else(|| TvError::NotFound(format!("MCP server `{name}`")))?;
            let mut client = tv_runtime::mcp::McpClient::connect(&name, &server).await?;
            let result = client.test().await?;
            if json_output {
                print_json(&json!({"server": name, "result": result}))?;
            } else {
                println!("{result}");
            }
            Ok(0)
        }
        McpCommand::Inspect { name } => {
            let server = config
                .mcp_servers
                .get(&name)
                .cloned()
                .ok_or_else(|| TvError::NotFound(format!("MCP server `{name}`")))?;
            let mut client = tv_runtime::mcp::McpClient::connect(&name, &server).await?;
            let tools = client.list_tools().await?;
            if json_output {
                print_json(&json!({"server": name, "config": server, "tools": tools}))?;
            } else {
                println!("server: {name}");
                println!("transport: {}", server.transport);
                for tool in tools {
                    println!("  {:<28} {}", tool.name, tool.description);
                }
            }
            Ok(0)
        }
    }
}

fn embedding_provider(
    config: &Config,
    paths: &Paths,
    provider_override: Option<&str>,
    model_override: Option<&str>,
) -> Option<(Arc<dyn tv_core::Provider>, String)> {
    let provider_name = provider_override.or(config.memory.embedding_provider.as_deref())?;
    let model = model_override
        .map(str::to_string)
        .or_else(|| config.memory.embedding_model.clone())?;
    let registry = Registry::from_config(config, paths).ok()?;
    let provider = registry.provider(provider_name).ok()?;
    Some((provider, model))
}

async fn memory_command(
    command: MemoryCommand,
    config_path: &Path,
    paths: &Paths,
    workspace: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let config = load_merged(config_path, workspace)?;
    let memory = MemoryStore::open(&paths.database)?;
    let project = workspace
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("workspace");
    match command {
        MemoryCommand::Search {
            query,
            project: project_arg,
            limit,
            semantic,
        } => {
            let project = project_arg.as_deref().or(Some(project));
            let records = if semantic {
                let (provider, model) = embedding_provider(&config, paths, None, None).ok_or_else(|| {
                    TvError::Config(
                        "semantic search requires memory.embedding_provider and memory.embedding_model"
                            .into(),
                    )
                })?;
                let vectors = provider.embed(&model, std::slice::from_ref(&query)).await?;
                let vector = vectors.first().ok_or_else(|| {
                    TvError::Provider("embedding provider returned no vector".into())
                })?;
                memory.semantic_search(
                    project,
                    vector,
                    &model,
                    limit,
                    config.memory.embedding_min_score,
                )?
            } else {
                memory.search_memories(project, &query, limit)?
            };
            if json_output {
                print_json(&records)?;
            } else {
                for record in records {
                    println!(
                        "{}  [{}] {} ({})",
                        record.id, record.kind, record.content, record.created_at
                    );
                }
            }
            Ok(0)
        }
        MemoryCommand::Add {
            content,
            kind,
            project: project_arg,
            tags,
            no_embed,
        } => {
            let tags: Vec<String> = tags
                .map(|value| {
                    value
                        .split(',')
                        .map(|tag| tag.trim().to_string())
                        .filter(|tag| !tag.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let project = project_arg.as_deref().or(Some(project));
            let mut embedding: Option<(String, Vec<f32>)> = None;
            if !no_embed {
                if let Some((provider, model)) = embedding_provider(&config, paths, None, None) {
                    match provider.embed(&model, std::slice::from_ref(&content)).await {
                        Ok(vectors) => {
                            if let Some(vector) = vectors.into_iter().next() {
                                embedding = Some((model, vector));
                            }
                        }
                        Err(error) => eprintln!(
                            "warning: embedding failed, storing lexical memory only: {error}"
                        ),
                    }
                }
            }
            let record = memory.add_memory_with_embedding(
                project,
                &kind,
                &content,
                "user",
                0.9,
                &tags,
                embedding
                    .as_ref()
                    .map(|(model, vector)| (model.as_str(), vector.as_slice())),
            )?;
            if json_output {
                print_json(&record)?;
            } else {
                println!("stored memory {}", record.id);
            }
            Ok(0)
        }
        MemoryCommand::List { limit } => {
            let records = memory.list_memories(limit)?;
            if json_output {
                print_json(&records)?;
            } else {
                for record in records {
                    println!(
                        "{}  [{}] {}",
                        record.id,
                        record.kind,
                        tv_core::util::truncate_chars(&record.content, 160)
                    );
                }
            }
            Ok(0)
        }
        MemoryCommand::Embed {
            limit,
            provider: provider_override,
            model: model_override,
        } => {
            let (provider, model) = embedding_provider(
                &config,
                paths,
                provider_override.as_deref(),
                model_override.as_deref(),
            )
            .ok_or_else(|| {
                TvError::Config(
                    "memory embedding requires memory.embedding_provider and memory.embedding_model, or --provider/--model"
                        .into(),
                )
            })?;
            let records = memory.list_memories(limit)?;
            let mut embedded = 0usize;
            for record in &records {
                match provider
                    .embed(&model, std::slice::from_ref(&record.content))
                    .await
                {
                    Ok(vectors) => {
                        if let Some(vector) = vectors.first() {
                            memory.upsert_embedding(&record.id, &model, vector)?;
                            embedded += 1;
                        }
                    }
                    Err(error) => {
                        eprintln!("warning: could not embed {}: {error}", record.id);
                        if embedded == 0 {
                            return Err(error);
                        }
                    }
                }
            }
            if json_output {
                print_json(&json!({"embedded": embedded, "model": model}))?;
            } else {
                println!("embedded {embedded} memory record(s) with {model}");
            }
            Ok(0)
        }
        MemoryCommand::Delete { id } => {
            if memory.delete_memory(&id)? {
                println!("deleted memory {id}");
            } else {
                println!("memory {id} not found");
            }
            Ok(0)
        }
    }
}

fn local_command(command: LocalCommand, config: &Config, json_output: bool) -> TvResult<i32> {
    match command {
        LocalCommand::Detect => {
            let hardware = tv_runtime::detect_hardware();
            let recommendation = tv_runtime::recommendation(&hardware);
            if json_output {
                print_json(&json!({
                    "hardware": hardware,
                    "recommendation": recommendation,
                    "configured_engine": config.local.engine,
                    "binary_present": tv_runtime::local::binary_exists(&config.local),
                }))?;
            } else {
                println!("OS: {}", hardware.os);
                println!("RAM: {} MB", hardware.ram_mb);
                for gpu in &hardware.gpus {
                    println!("GPU: {} ({} MB VRAM)", gpu.name, gpu.vram_mb);
                }
                println!("recommendation: {recommendation}");
                println!(
                    "local engine: {} (binary present: {})",
                    config.local.engine,
                    tv_runtime::local::binary_exists(&config.local)
                );
            }
            Ok(0)
        }
        LocalCommand::Plan => {
            let args = tv_runtime::local::command(&config.local)?;
            if json_output {
                print_json(&json!({"argv": args, "config": config.local}))?;
            } else {
                println!("{}", args.join(" "));
            }
            Ok(0)
        }
        LocalCommand::Serve { dry_run } => {
            let mut child = tv_runtime::local::launch(&config.local, dry_run)?;
            if let Some(child) = child.as_mut() {
                println!("local server pid {}", child.id());
                let status = child
                    .wait()
                    .map_err(|error| TvError::Config(format!("local server failed: {error}")))?;
                return Ok(status.code().unwrap_or(1));
            }
            Ok(0)
        }
    }
}

async fn integrations_command(
    config: &Config,
    probe: bool,
    query: Option<&str>,
    workspace: &Path,
    json_output: bool,
) -> TvResult<i32> {
    let integrations = Integrations::from_config(&config.integrations);
    let mut reports = Vec::new();
    for status in integrations.statuses() {
        reports.push(json!({"name": status.name, "available": status.available, "command": status.command, "detail": status.detail}));
    }
    let mut failures = 0;
    if probe {
        if integrations.vaulta.status().available {
            match integrations.vaulta.capabilities().await {
                Ok(value) => reports.push(json!({"name":"vaulta.probe","ok":true,"detail":format!("{} commands", value.pointer("/commands").and_then(|v| v.as_array()).map(|v| v.len()).unwrap_or(0))})),
                Err(error) => { failures += 1; reports.push(json!({"name":"vaulta.probe","ok":false,"detail":error.to_string()})); }
            }
            match integrations
                .vaulta
                .advise(query.unwrap_or("agent context probe"), None, None, 400, 3)
                .await
            {
                Ok(value) => reports.push(json!({
                    "name": "vaulta.advise",
                    "ok": true,
                    "detail": format!(
                        "{} estimated tokens",
                        value.get("estimated_tokens").and_then(|v| v.as_u64()).unwrap_or(0)
                    ),
                })),
                Err(error) => {
                    failures += 1;
                    reports.push(
                        json!({"name":"vaulta.advise","ok":false,"detail":error.to_string()}),
                    );
                }
            }
        } else {
            failures += 1;
            reports.push(json!({"name":"vaulta.probe","ok":false,"detail":"vaulta unavailable"}));
        }
        if integrations.trics.status().available {
            match integrations.trics.status_json(Some(workspace)).await {
                Ok(value) => reports
                    .push(json!({"name":"trics.probe","ok":true,"detail":trics_summary(&value)})),
                Err(error) => {
                    failures += 1;
                    reports
                        .push(json!({"name":"trics.probe","ok":false,"detail":error.to_string()}));
                }
            }
            match integrations.trics.brief(Some(workspace), query.unwrap_or("agent context probe"), 500, 5).await {
                Ok(value) => reports.push(json!({
                    "name": "trics.brief",
                    "ok": true,
                    "detail": format!(
                        "{} relevant file(s), {} estimated tokens",
                        value.get("relevant_files").and_then(|v| v.as_array()).map(|v| v.len()).unwrap_or(0),
                        value.get("estimated_tokens").and_then(|v| v.as_u64()).unwrap_or(0)
                    ),
                })),
                Err(error) => {
                    failures += 1;
                    reports.push(json!({"name":"trics.brief","ok":false,"detail":error.to_string()}));
                }
            }
        } else {
            failures += 1;
            reports.push(json!({"name":"trics.probe","ok":false,"detail":"trics unavailable"}));
        }
        if let Some(query) = query {
            match integrations.vaulta.search(query, None, 10).await {
                Ok(search) => reports.push(json!({
                    "name": "vaulta.search",
                    "ok": true,
                    "detail": format!("{} hit(s) for `{}`", search.hits.len(), query),
                })),
                Err(error) => {
                    failures += 1;
                    reports.push(
                        json!({"name": "vaulta.search", "ok": false, "detail": error.to_string()}),
                    );
                }
            }
            if integrations.trics.status().available {
                match integrations.trics.impact(Some(workspace), Some("src/main.rs")).await {
                    Ok(impact) => reports.push(json!({
                        "name": "trics.impact",
                        "ok": true,
                        "detail": format!("{} changed file(s)", impact.get("changed_files").and_then(|value| value.as_array()).map(|items| items.len()).unwrap_or(0)),
                    })),
                    Err(error) => {
                        failures += 1;
                        reports.push(json!({"name": "trics.impact", "ok": false, "detail": error.to_string()}));
                    }
                }
            }
        }
        if integrations.replay.enabled() {
            match integrations.replay.health().await {
                Ok(value) => {
                    let recordings = value
                        .get("recordings")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    reports.push(json!({"name":"replay.probe","ok":true,"detail":value}));
                    if recordings > 0 {
                        match integrations.replay.latest_digest(500).await {
                            Ok(digest) => reports.push(json!({
                                "name": "replay.digest",
                                "ok": true,
                                "detail": format!(
                                    "{} estimated tokens",
                                    digest.get("estimatedTokens").and_then(|v| v.as_u64()).unwrap_or(0)
                                ),
                            })),
                            Err(error) => {
                                failures += 1;
                                reports.push(json!({"name":"replay.digest","ok":false,"detail":error.to_string()}));
                            }
                        }
                    }
                }
                Err(error) => {
                    failures += 1;
                    reports
                        .push(json!({"name":"replay.probe","ok":false,"detail":error.to_string()}));
                }
            }
        }
    }
    if json_output {
        print_json(&reports)?;
    } else {
        for report in &reports {
            let name = report["name"].as_str().unwrap_or("integration");
            if let Some(ok) = report["ok"].as_bool() {
                println!(
                    "{} {:<20} {}",
                    if ok { "PASS" } else { "FAIL" },
                    name,
                    report["detail"].as_str().unwrap_or("")
                );
            } else {
                println!(
                    "{:<18} {:<10} {}",
                    name,
                    if report["available"].as_bool().unwrap_or(false) {
                        "ready"
                    } else {
                        "unavailable"
                    },
                    report["detail"].as_str().unwrap_or("")
                );
            }
        }
    }
    Ok(if failures == 0 { 0 } else { 1 })
}

fn trics_summary(value: &serde_json::Value) -> String {
    format!(
        "{} files, {} symbols, {} open findings",
        value
            .get("files")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        value
            .get("symbols")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        value
            .pointer("/findings/open")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    )
}

async fn replay_command(
    command: ReplayCommand,
    config_path: &Path,
    paths: &Paths,
    json_output: bool,
) -> TvResult<i32> {
    let config = load_global(config_path)?;
    let replay = ReplayAdapter::new(&config.integrations.replay);
    match command {
        ReplayCommand::List { limit } => {
            match replay.list_recordings(limit).await {
                Ok(recordings) => {
                    if json_output {
                        print_json(&recordings)?;
                    } else {
                        for recording in recordings {
                            println!(
                                "{:<24} {:<20} events={} errors={} {}",
                                recording.id,
                                recording.name,
                                recording.event_count,
                                recording.error_count,
                                recording.started_at
                            );
                        }
                    }
                }
                Err(error) => {
                    eprintln!("Replay collector unavailable: {error}; local recordings:");
                    let local = LocalRecorder::new(&paths.recordings);
                    for (id, path) in local.list()? {
                        println!("{id}  {}", path.display());
                    }
                }
            }
            Ok(0)
        }
        ReplayCommand::Inspect { id } => {
            match replay.get_recording(&id).await {
                Ok(value) => {
                    if json_output {
                        print_json(&value)?;
                    } else {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                    }
                }
                Err(error) => {
                    let local = LocalRecorder::new(&paths.recordings);
                    match local.read(&id) {
                        Ok(events) => {
                            if json_output {
                                print_json(&events)?;
                            } else {
                                for event in events {
                                    println!("{}", serde_json::to_string(&event)?);
                                }
                            }
                        }
                        Err(_) => return Err(error),
                    }
                }
            }
            Ok(0)
        }
        ReplayCommand::Digest { id, budget } => {
            let value = match id {
                Some(id) => replay.digest(&id, budget).await?,
                None => replay.latest_digest(budget).await?,
            };
            if json_output {
                print_json(&value)?;
            } else {
                println!(
                    "{}",
                    value
                        .get("summary")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("Replay digest")
                );
                if let Some(first) = value.get("firstError") {
                    println!(
                        "\nfirst error: seq={} type={} message={}",
                        first
                            .get("seq")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0),
                        first
                            .get("type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("-"),
                        first
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                    );
                }
                for failure in value
                    .get("failures")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    println!(
                        "failure x{} {} — {}",
                        failure
                            .get("count")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0),
                        failure
                            .get("type")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("-"),
                        failure
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                    );
                }
                for check in value
                    .get("suggestedChecks")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(check) = check.as_str() {
                        println!("next: {check}");
                    }
                }
            }
            Ok(0)
        }
        ReplayCommand::Local => {
            let local = LocalRecorder::new(&paths.recordings);
            let entries = local.list()?;
            if json_output {
                print_json(
                    &entries
                        .iter()
                        .map(|(id, path)| json!({"id": id, "path": path}))
                        .collect::<Vec<_>>(),
                )?;
            } else {
                for (id, path) in entries {
                    println!("{id}  {}", path.display());
                }
            }
            Ok(0)
        }
    }
}

fn config_command(
    command: ConfigCommand,
    config_path: &Path,
    workspace: &Path,
    json_output: bool,
) -> TvResult<i32> {
    match command {
        ConfigCommand::Show => {
            let config = load_merged(config_path, workspace)?;
            if json_output {
                print_json(&config)?;
            } else {
                print!("{}", toml::to_string_pretty(&config)?);
            }
            Ok(0)
        }
        ConfigCommand::Validate => {
            let config = load_merged(config_path, workspace)?;
            config.validate()?;
            println!("configuration is valid: {}", config_path.display());
            Ok(0)
        }
        ConfigCommand::Explain => {
            println!("Configuration precedence (highest last): built-in defaults -> {} -> {}/.tv.toml -> CLI overrides", config_path.display(), workspace.display());
            println!(
                "Agent profiles and model routing are resolved from the merged configuration."
            );
            Ok(0)
        }
        ConfigCommand::Set { key, value } => {
            let original = std::fs::read_to_string(config_path).unwrap_or_default();
            let mut document: toml_edit::DocumentMut = original
                .parse()
                .map_err(|error: toml_edit::TomlError| TvError::Config(error.to_string()))?;
            let parsed: toml_edit::DocumentMut = match format!("value = {value}").parse() {
                Ok(parsed) => parsed,
                Err(_) => {
                    // CLI convenience: paths and other free text often arrive
                    // unquoted. Fall back to a TOML basic string rather than
                    // rejecting a value that is plainly a string.
                    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
                    format!("value = \"{escaped}\"")
                        .parse()
                        .map_err(|error: toml_edit::TomlError| TvError::Config(error.to_string()))?
                }
            };
            let item = parsed
                .get("value")
                .cloned()
                .ok_or_else(|| TvError::Config("could not parse value".into()))?;
            set_dotted(&mut document, &key, item)?;
            let text = document.to_string();
            std::fs::write(config_path, &text)?;
            match Config::load(config_path) {
                Ok(config) => {
                    config.validate()?;
                    println!("set {key} = {value}");
                    Ok(0)
                }
                Err(error) => {
                    std::fs::write(config_path, original)?;
                    Err(TvError::Config(format!(
                        "configuration change rejected: {error}"
                    )))
                }
            }
        }
    }
}

fn set_dotted(
    document: &mut toml_edit::DocumentMut,
    key: &str,
    item: toml_edit::Item,
) -> TvResult<()> {
    let parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err(TvError::Config("empty configuration key".into()));
    }
    let mut table = document.as_table_mut();
    for part in &parts[..parts.len() - 1] {
        if !table.contains_key(part) {
            table.insert(part, toml_edit::Item::Table(toml_edit::Table::new()));
        }
        table = table
            .get_mut(part)
            .and_then(|item| item.as_table_mut())
            .ok_or_else(|| TvError::Config(format!("`{part}` is not a table")))?;
    }
    table.insert(parts[parts.len() - 1], item);
    Ok(())
}

struct CliApprover;

#[async_trait]
impl Approver for CliApprover {
    async fn approve(&self, request: &ApprovalRequest) -> TvResult<bool> {
        if !std::io::stdin().is_terminal() {
            eprintln!("approval required for {} but stdin is not interactive; rerun with --yes for deliberate non-interactive use", request.tool);
            return Ok(false);
        }
        eprintln!("\napproval required: {}", request.tool);
        eprintln!("risk: {:?}", request.risk);
        eprintln!("{}", request.summary);
        if let Some(command) = &request.command {
            eprintln!("command: {command}");
        }
        if let Some(path) = &request.path {
            eprintln!("path: {path}");
        }
        print!("approve? [y/N] ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|error| TvError::Config(error.to_string()))?;
        Ok(matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_config_set_creates_tables() {
        let mut document: toml_edit::DocumentMut = String::new().parse().unwrap();
        let parsed: toml_edit::DocumentMut = "value = 3".parse().unwrap();
        set_dotted(
            &mut document,
            "context.max_context",
            parsed.get("value").cloned().unwrap(),
        )
        .unwrap();
        assert_eq!(document["context"]["max_context"].as_integer(), Some(3));
    }
}
