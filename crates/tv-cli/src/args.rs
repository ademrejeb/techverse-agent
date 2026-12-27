use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;
use tv_core::models::AgentMode;

#[derive(Debug, Parser)]
#[command(
    name = "tv",
    version,
    about = "TechVerse agent: model-agnostic engineering agent harness",
    long_about = "A local-first agent harness with provider routing, bounded context, tools, skills, memory and ecosystem adapters. Rust owns the runtime; models are replaceable."
)]
pub struct Cli {
    /// Override the global configuration file.
    #[arg(long, global = true, env = "TV_CONFIG")]
    pub config: Option<PathBuf>,
    /// Machine-readable output where supported.
    #[arg(long, global = true)]
    pub json: bool,
    /// Disable ANSI styling.
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Optional workspace directory for the TUI (`tv .`, `tv C:\\project`)
    /// or a task to start immediately (`tv "fix the login bug"`).
    #[arg(value_name = "TARGET")]
    pub target: Option<String>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create configuration and local data directories.
    Init {
        /// Replace an existing configuration with defaults.
        #[arg(long)]
        force: bool,
    },
    /// Diagnose configuration, storage, providers, models and integrations.
    Doctor,
    /// Show the current local intelligence status.
    Status,
    /// Manage model providers.
    #[command(alias = "providers")]
    Provider {
        #[command(subcommand)]
        command: ProviderCommand,
    },
    /// Manage the model registry.
    #[command(alias = "models")]
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Inspect agent profiles.
    #[command(alias = "agents")]
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Run an engineering task autonomously.
    Run(RunArgs),
    /// Inspect durable plans and task checkpoints.
    Tasks {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// List the tools registered in this build.
    Tools,
    /// Review the current Git diff with the reviewer agent.
    Review(ReviewArgs),
    /// Print the working-tree diff (or a base comparison).
    Diff(DiffArgs),
    /// Undo workspace file changes recorded by a previous run.
    Undo(UndoArgs),
    /// Resume the last user task in a persisted session.
    Resume(ResumeArgs),
    /// Export a session or the current status as JSON.
    Export {
        /// Session id. Omit to export recent sessions.
        session: Option<String>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Show configured lifecycle hooks.
    Hooks,
    /// Show language-server availability for this workspace.
    Lsp,
    /// List, install or remove filesystem plugin manifests (MCP transports).
    Plugins {
        #[command(subcommand)]
        command: Option<PluginCommand>,
    },
    /// Restore a session transcript from its latest checkpoint.
    Restore {
        session: String,
        /// Use this checkpoint id instead of the latest one.
        #[arg(long)]
        checkpoint: Option<String>,
    },
    /// Produce a read-only implementation plan.
    Plan(RunArgs),
    /// Interactive multi-turn session.
    Chat(ChatArgs),
    /// Manage portable SKILL.md skills.
    #[command(alias = "skills")]
    Skill {
        #[command(subcommand)]
        command: SkillCommand,
    },
    /// Manage MCP servers.
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Inspect and write local memory.
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Hardware-aware local inference planning and launch.
    Local {
        #[command(subcommand)]
        command: LocalCommand,
    },
    /// Inspect and optionally probe ecosystem integrations.
    Integrations {
        /// Execute each adapter's read-only capability/health command.
        #[arg(long)]
        probe: bool,
        /// Also run a Vaulta search and a TRICS impact query.
        #[arg(long)]
        query: Option<String>,
    },
    /// Inspect Replay recordings.
    Replay {
        #[command(subcommand)]
        command: ReplayCommand,
    },
    /// Inspect or edit configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Run offline invariant checks, or a real model/trajectory suite.
    Eval {
        /// JSON suite of cases. Omit for offline harness invariants.
        #[arg(long)]
        suite: Option<PathBuf>,
    },
    /// Let a folder's own .tv.toml and plugins run commands. Only for projects you wrote or reviewed.
    Trust {
        /// Folder to trust, with everything below it. Defaults to the current one.
        path: Option<PathBuf>,
    },
    /// Start the local API used by editor integrations.
    Serve {
        /// Permit workspace writes and shell tools through the API.
        #[arg(long)]
        allow_writes: bool,
    },
    /// Open the terminal dashboard.
    Tui,
    /// Run one command through the configured sandbox (diagnostics).
    #[command(hide = true)]
    SandboxExec {
        /// Executable to run.
        program: String,
        /// Arguments passed verbatim.
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Generate shell completions.
    Completions { shell: Shell },
}

#[derive(Debug, Args, Clone)]
pub struct RunArgs {
    /// Task description. Multiple words are joined. Omit with --resume to
    /// continue the session's previous user task.
    #[arg(trailing_var_arg = true)]
    pub task: Vec<String>,
    #[arg(long)]
    pub profile: Option<String>,
    /// Pin a configured model key for this run (for example
    /// `ollama/qwen2.5-coder:7b`). Omit to use routing.
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long, value_enum)]
    pub mode: Option<ModeArg>,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    /// Approve write and shell actions without prompting. Use deliberately.
    #[arg(long)]
    pub yes: bool,
    /// Verification command to run after completion. Repeatable.
    #[arg(long = "verify")]
    pub verify: Vec<String>,
    #[arg(long)]
    pub max_steps: Option<u32>,
    /// Resume a persisted session id.
    #[arg(long)]
    pub resume: Option<String>,
    /// Use a specific session id.
    #[arg(long)]
    pub session: Option<String>,
    /// Print model deltas as they arrive. Streaming falls back to a normal
    /// request when the provider does not support it.
    #[arg(long)]
    pub stream: bool,
    /// Attach a persisted plan by id.
    #[arg(long)]
    pub plan_id: Option<String>,
    /// Disable automatic planning for this run.
    #[arg(long)]
    pub no_plan: bool,
}

#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    /// List installed plugin manifests.
    List,
    /// Install a local directory or Git repository.
    Install {
        /// Local plugin directory (or plugin.toml path).
        source: Option<PathBuf>,
        /// Clone a Git repository instead.
        #[arg(long)]
        git: Option<String>,
        #[arg(long, default_value = "main")]
        reference: String,
        /// Expected SHA-256 of plugin.toml.
        #[arg(long)]
        sha256: Option<String>,
        /// Pinned base64 Ed25519 public key; requires plugin.toml.sig.
        #[arg(long)]
        public_key: Option<String>,
        /// Replace an existing plugin with the same name.
        #[arg(long)]
        force: bool,
    },
    /// Reinstall a plugin from its recorded local/Git source.
    Update { name: String },
    /// Remove an installed plugin.
    Remove {
        name: String,
        /// Required to delete the plugin directory.
        #[arg(long)]
        yes: bool,
    },
    /// Validate a local manifest and optional signature without installing.
    Validate {
        path: PathBuf,
        #[arg(long)]
        public_key: Option<String>,
        /// Signature file; defaults to plugin.toml.sig next to the manifest.
        #[arg(long)]
        signature: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// List durable plans.
    List {
        /// Include plans for every workspace.
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Show one plan with tasks and acceptance criteria.
    Show { id: String },
    /// List recovery checkpoints for a session.
    Checkpoints {
        session: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Debug, Args, Clone)]
pub struct ReviewArgs {
    /// Diff against this revision (for example `main`). Omit to review the working tree.
    #[arg(long)]
    pub base: Option<String>,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub max_steps: Option<u32>,
}

#[derive(Debug, Args, Clone)]
pub struct UndoArgs {
    /// Run id. Omit to use the newest run with recorded file changes.
    #[arg(long)]
    pub run: Option<String>,
    /// List the files that would be restored without changing them.
    #[arg(long)]
    pub list: bool,
    /// Apply the undo. Without it, the command only prints a preview.
    #[arg(long)]
    pub yes: bool,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct DiffArgs {
    /// Compare against this revision (for example `main`).
    #[arg(long)]
    pub base: Option<String>,
    /// Limit the diff to one path.
    #[arg(long)]
    pub path: Option<String>,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
}

#[derive(Debug, Args, Clone)]
pub struct ResumeArgs {
    pub session: String,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub yes: bool,
    #[arg(long)]
    pub max_steps: Option<u32>,
}

#[derive(Debug, Args, Clone)]
pub struct ChatArgs {
    #[arg(long)]
    pub profile: Option<String>,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    #[arg(long)]
    pub yes: bool,
    #[arg(long)]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum ModeArg {
    Direct,
    Plan,
    Autonomous,
    Review,
    Research,
    LocalEfficient,
    SpecDriven,
}

impl From<ModeArg> for AgentMode {
    fn from(value: ModeArg) -> Self {
        match value {
            ModeArg::Direct => AgentMode::Direct,
            ModeArg::Plan => AgentMode::Plan,
            ModeArg::Autonomous => AgentMode::Autonomous,
            ModeArg::Review => AgentMode::Review,
            ModeArg::Research => AgentMode::Research,
            ModeArg::LocalEfficient => AgentMode::LocalEfficient,
            ModeArg::SpecDriven => AgentMode::SpecDriven,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ProviderCommand {
    /// List configured providers and presets.
    List,
    /// Add a provider from a preset or a custom endpoint.
    Add {
        /// Preset id, for example openai, anthropic, openrouter, ollama.
        preset: Option<String>,
        /// Configuration name when adding a custom endpoint.
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long, value_parser = ["openai", "anthropic", "ollama", "custom"])]
        kind: Option<String>,
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
        /// Add a model id without discovery.
        #[arg(long)]
        model: Option<String>,
        /// Do not attempt model discovery.
        #[arg(long)]
        no_discover: bool,
    },
    /// Test connectivity and model listing.
    Test { name: String },
    /// Discover models for one provider.
    Models { name: String },
    /// Remove a provider from configuration.
    Remove { name: String },
}

#[derive(Debug, Subcommand)]
pub enum ModelCommand {
    List,
    /// Discover models from all enabled providers and merge them into config.
    Discover,
    Inspect {
        key: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    List,
    Inspect { name: String },
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    List,
    /// Install a local skill directory, a SKILL.md file, or a git repository.
    Install {
        /// Local directory or SKILL.md path. Omit when using --git.
        source: Option<PathBuf>,
        /// Clone a git repository and install every SKILL.md found.
        #[arg(long)]
        git: Option<String>,
        /// Git branch or tag (default: main).
        #[arg(long, default_value = "main")]
        reference: String,
        /// HTTP(S) JSON registry index.
        #[arg(long)]
        registry: Option<String>,
        /// Registry skill name (required with --registry).
        #[arg(long)]
        name: Option<String>,
        /// Expected SHA-256 of the installed SKILL.md.
        #[arg(long)]
        sha256: Option<String>,
        /// Pinned base64 Ed25519 public key for a signed registry.
        #[arg(long)]
        public_key: Option<String>,
    },
    Remove {
        name: String,
    },
    Inspect {
        name: String,
    },
    /// Search installed skills by name, description or body.
    Search {
        query: String,
        /// Search a remote JSON registry instead of installed skills.
        #[arg(long)]
        registry: Option<String>,
    },
    /// Update a git-installed skill from its recorded source.
    Update {
        name: String,
    },
    /// Validate a local skill file without installing it.
    Validate {
        path: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    List,
    Add {
        name: String,
        #[arg(long)]
        command: Option<String>,
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        oauth_token_url: Option<String>,
        #[arg(long)]
        oauth_client_id: Option<String>,
        #[arg(long)]
        oauth_client_secret_env: Option<String>,
        #[arg(long = "oauth-scope")]
        oauth_scopes: Vec<String>,
    },
    Remove {
        name: String,
    },
    Test {
        name: String,
    },
    /// Show configuration and discovered tools for one server.
    Inspect {
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum LocalCommand {
    /// Detect RAM/GPU and suggest a model class.
    Detect,
    /// Print the llama.cpp/vLLM launch command.
    Plan,
    /// Start the configured local server in the foreground.
    Serve {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MemoryCommand {
    Search {
        query: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Use configured embedding provider/model (cosine similarity).
        #[arg(long)]
        semantic: bool,
    },
    Add {
        content: String,
        #[arg(long, default_value = "note")]
        kind: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        tags: Option<String>,
        /// Store without generating an embedding.
        #[arg(long)]
        no_embed: bool,
    },
    /// Backfill embeddings for stored memories using the configured provider.
    Embed {
        #[arg(long, default_value_t = 500)]
        limit: usize,
        /// Override the configured embedding provider for this backfill.
        #[arg(long)]
        provider: Option<String>,
        /// Override the configured embedding model for this backfill.
        #[arg(long)]
        model: Option<String>,
    },
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Delete {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReplayCommand {
    /// List recordings from the local Replay collector.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Inspect {
        id: String,
    },
    /// Compact evidence digest for a recording (or the latest recording).
    Digest {
        /// Recording id; omit to use the latest recording.
        id: Option<String>,
        /// Approximate token budget for the digest.
        #[arg(long, default_value_t = 1200)]
        budget: usize,
    },
    /// List local fallback recordings written by tv.
    Local,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    Show,
    Validate,
    Explain,
    Set { key: String, value: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn tui_target_accepts_directory_or_task() {
        let dir = Cli::try_parse_from(["tv", "."]).unwrap();
        assert!(dir.command.is_none());
        assert_eq!(dir.target.as_deref(), Some("."));
        let task = Cli::try_parse_from(["tv", "fix the login bug"]).unwrap();
        assert!(task.command.is_none());
        assert_eq!(task.target.as_deref(), Some("fix the login bug"));
        let json = Cli::try_parse_from(["tv", "--json", "skills", "list"]).unwrap();
        assert!(matches!(json.command, Some(Command::Skill { .. })));
        assert!(json.target.is_none());
    }

    #[test]
    fn known_subcommands_still_parse() {
        let run = Cli::try_parse_from(["tv", "run", "do the thing"]).unwrap();
        assert!(matches!(run.command, Some(Command::Run(_))));
        assert!(run.target.is_none());
    }
}
