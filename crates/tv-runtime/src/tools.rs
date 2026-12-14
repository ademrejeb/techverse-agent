use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use globset::Glob;
use ignore::WalkBuilder;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tv_core::models::{RiskLevel, ToolDefinition, ToolResult};
use tv_core::policy::{classify_command, WorkspacePolicy};
use tv_core::{TvError, TvResult};
use tv_integrations::Integrations;
use tv_memory::MemoryStore;

use crate::journal::{CapturedFile, FileJournal};
use crate::lsp::LspManager;
use crate::patch::{self, LineEdit};
use crate::sandbox::{self, SandboxPolicy};
use crate::skills::SkillRegistry;
use crate::subagents::{SubagentFactory, SubagentRequest};

pub struct ToolContext {
    pub workspace: PathBuf,
    pub policy: WorkspacePolicy,
    pub integrations: Integrations,
    pub memory: MemoryStore,
    pub skills: Arc<SkillRegistry>,
    pub sandbox: SandboxPolicy,
    pub plan: PlanState,
    pub lsp: LspManager,
    pub subagents: Option<Arc<SubagentFactory>>,
    pub delegations_left: Arc<std::sync::atomic::AtomicU32>,
    pub journal: Option<FileJournal>,
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;
    fn requires_approval(&self, _args: &Value) -> bool {
        false
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Normal
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult>;
}

pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn builtin() -> Self {
        let mut registry = Self {
            tools: BTreeMap::new(),
        };
        registry.register(Arc::new(ReadFile));
        registry.register(Arc::new(ReadMultipleFiles));
        registry.register(Arc::new(ListDir));
        registry.register(Arc::new(GlobFiles));
        registry.register(Arc::new(FindFiles));
        registry.register(Arc::new(FileInfo));
        registry.register(Arc::new(SearchText));
        registry.register(Arc::new(WriteFile));
        registry.register(Arc::new(EditFile));
        registry.register(Arc::new(EditLines));
        registry.register(Arc::new(ApplyPatch));
        registry.register(Arc::new(MoveFile));
        registry.register(Arc::new(DeleteFile));
        registry.register(Arc::new(RunCommand));
        registry.register(Arc::new(GitStatus));
        registry.register(Arc::new(GitDiff));
        registry.register(Arc::new(GitLog));
        registry.register(Arc::new(GitShow));
        registry.register(Arc::new(GitBranch));
        registry.register(Arc::new(GitCheckout));
        registry.register(Arc::new(GitStage));
        registry.register(Arc::new(GitUnstage));
        registry.register(Arc::new(GitCommit));
        registry.register(Arc::new(GitWorktree));
        registry.register(Arc::new(UpdatePlan));
        registry.register(Arc::new(TaskUpdate));
        registry.register(Arc::new(TaskList));
        registry.register(Arc::new(Remember));
        registry.register(Arc::new(VaultaSearch));
        registry.register(Arc::new(TricsStatus));
        registry.register(Arc::new(TricsSearch));
        registry.register(Arc::new(TricsImpact));
        registry.register(Arc::new(TechverseAnalyze));
        registry.register(Arc::new(ReplayStatus));
        registry.register(Arc::new(LspDiagnostics));
        registry.register(Arc::new(LspDefinition));
        registry.register(Arc::new(LspReferences));
        registry.register(Arc::new(LspHover));
        registry.register(Arc::new(LspSymbols));
        registry.register(Arc::new(LspRename));
        registry.register(Arc::new(LspCodeActions));
        registry.register(Arc::new(LspFormat));
        registry.register(Arc::new(LspWorkspaceDiagnostics));
        registry.register(Arc::new(DelegateAgent));
        registry.register(Arc::new(McpListResources));
        registry.register(Arc::new(McpReadResource));
        registry.register(Arc::new(McpListPrompts));
        registry.register(Arc::new(McpGetPrompt));
        registry.register(Arc::new(LoadSkill));
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.definition().name, tool);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn definitions(&self, allowed: &[String]) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .filter(|(name, _)| allowed.is_empty() || allowed.iter().any(|item| item == *name))
            .map(|(_, tool)| tool.definition())
            .collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }
}

fn string_arg(args: &Value, name: &str) -> TvResult<String> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| TvError::Tool(format!("missing string argument `{name}`")))
}

fn optional_string(args: &Value, name: &str) -> Option<String> {
    args.get(name).and_then(Value::as_str).map(str::to_string)
}

fn record_file_change(
    context: &ToolContext,
    path: &Path,
    kind: &str,
    before: Option<CapturedFile>,
) -> String {
    match (context.journal.as_ref(), before) {
        (Some(journal), Some(before)) => match journal.record(path, kind, &before) {
            Ok(()) => String::new(),
            Err(error) => format!("\nwarning: undo journal failed: {error}"),
        },
        _ => String::new(),
    }
}

fn ok(content: impl Into<String>) -> ToolResult {
    ToolResult {
        ok: true,
        content: content.into(),
        metadata: Value::Null,
    }
}

struct ReadFile;
#[async_trait]
impl Tool for ReadFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a UTF-8 text file inside the workspace. Use start_line/end_line for large files. Set hash_lines=true to get LINE:HASH anchors for edit_lines. The first line reports the file sha256 for expected_sha256 writes.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1},
                    "hash_lines": {"type": "boolean"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let bytes = std::fs::read(&path)?;
        let hash = patch::sha256_hex(&bytes);
        let text = String::from_utf8_lossy(&bytes);
        let start = args
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let end = args
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|value| value as usize);
        let hash_lines = args
            .get("hash_lines")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let body = if hash_lines {
            patch::hashline_text(&text, start, end)
        } else if start > 1 || end.is_some() {
            text.lines()
                .enumerate()
                .filter(|(index, _)| *index + 1 >= start && end.is_none_or(|end| *index < end))
                .map(|(index, line)| format!("{:>6}\t{}", index + 1, line))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            text.to_string()
        };
        let header = format!(
            "[sha256:{hash} lines:{} bytes:{}]\n",
            text.lines().count(),
            bytes.len()
        );
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&format!("{header}{body}"), 200_000),
            metadata: json!({"sha256": hash, "path": path}),
        })
    }
}

struct ReadMultipleFiles;
#[async_trait]
impl Tool for ReadMultipleFiles {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_multiple_files".into(),
            description: "Read up to 20 workspace text files in one call. Prefer this over many separate reads when gathering context.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "paths":{"type":"array","items":{"type":"string"},"maxItems":20},
                    "max_chars_per_file":{"type":"integer","minimum":500}
                },
                "required":["paths"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let paths = args
            .get("paths")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Tool("missing array argument `paths`".into()))?;
        let per_file = args
            .get("max_chars_per_file")
            .and_then(Value::as_u64)
            .unwrap_or(40_000)
            .clamp(500, 120_000) as usize;
        let mut sections = Vec::new();
        let mut total = 0usize;
        for value in paths.iter().take(20) {
            let Some(raw) = value.as_str() else {
                continue;
            };
            match context.policy.ensure_read(Path::new(raw)) {
                Ok(path) => {
                    let bytes = std::fs::read(&path)?;
                    if bytes.contains(&0) {
                        sections.push(format!("## {raw}\n(binary file skipped)"));
                        continue;
                    }
                    let text = String::from_utf8_lossy(&bytes);
                    let remaining = 200_000usize.saturating_sub(total);
                    let body = tv_core::util::truncate_chars(&text, per_file.min(remaining));
                    total += body.len();
                    sections.push(format!(
                        "## {raw} [sha256:{}]\n{}",
                        patch::sha256_hex(&bytes),
                        body
                    ));
                    if total >= 200_000 {
                        sections.push("(total output limit reached)".into());
                        break;
                    }
                }
                Err(error) => sections.push(format!("## {raw}\n(error: {error})")),
            }
        }
        Ok(ok(sections.join("\n\n")))
    }
}

struct ListDir;
#[async_trait]
impl Tool for ListDir {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "list_dir".into(),
            description: "List immediate entries of a workspace directory.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":[],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let relative = optional_string(&args, "path").unwrap_or_else(|| ".".into());
        let path = context.policy.ensure_read(Path::new(&relative))?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            entries.push(json!({
                "name": entry.file_name().to_string_lossy(),
                "type": if metadata.is_dir() { "dir" } else { "file" },
                "size": metadata.len(),
            }));
            if entries.len() >= 500 {
                break;
            }
        }
        Ok(ok(serde_json::to_string_pretty(&entries)?))
    }
}

struct GlobFiles;
#[async_trait]
impl Tool for GlobFiles {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "glob".into(),
            description: "List workspace files matching a glob such as `crates/**/*.rs` or `src/*.ts`. Respects .gitignore and skips build outputs.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"pattern":{"type":"string"},"path":{"type":"string"},"max_results":{"type":"integer","minimum":1,"maximum":5000}},
                "required":["pattern"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let pattern = string_arg(&args, "pattern")?;
        let glob = Glob::new(&pattern)
            .map_err(|error| TvError::Tool(format!("invalid glob `{pattern}`: {error}")))?;
        let matcher = glob.compile_matcher();
        let root = match optional_string(&args, "path") {
            Some(path) => context.policy.ensure_read(Path::new(&path))?,
            None => context.workspace.clone(),
        };
        let max = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(500)
            .clamp(1, 5000) as usize;
        let mut matches = Vec::new();
        let walker = ignore_walker(&root);
        for entry in walker {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(&root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            if matcher.is_match(&relative) || matcher.is_match(entry.path()) {
                matches.push(relative);
                if matches.len() >= max {
                    break;
                }
            }
        }
        matches.sort();
        Ok(ok(if matches.is_empty() {
            "no matching files".into()
        } else {
            matches.join("\n")
        }))
    }
}

struct FindFiles;
#[async_trait]
impl Tool for FindFiles {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "find_files".into(),
            description: "Find files by substring or glob in the file name (for example `auth` or `*.test.ts`).".into(),
            parameters: json!({
                "type":"object",
                "properties":{"query":{"type":"string"},"path":{"type":"string"},"max_results":{"type":"integer","minimum":1,"maximum":2000}},
                "required":["query"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let query = string_arg(&args, "query")?;
        let root = match optional_string(&args, "path") {
            Some(path) => context.policy.ensure_read(Path::new(&path))?,
            None => context.workspace.clone(),
        };
        let max = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 2000) as usize;
        let glob = if query.contains('*') || query.contains('?') {
            Some(
                Glob::new(&query)
                    .map_err(|error| TvError::Tool(format!("invalid glob: {error}")))?
                    .compile_matcher(),
            )
        } else {
            None
        };
        let needle = query.to_ascii_lowercase();
        let mut matches = Vec::new();
        for entry in ignore_walker(&root) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let hit = glob
                .as_ref()
                .map(|matcher| matcher.is_match(entry.path()) || matcher.is_match(&name))
                .unwrap_or_else(|| name.contains(&needle));
            if hit {
                matches.push(
                    entry
                        .path()
                        .strip_prefix(&root)
                        .unwrap_or(entry.path())
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
                if matches.len() >= max {
                    break;
                }
            }
        }
        matches.sort();
        Ok(ok(if matches.is_empty() {
            "no files found".into()
        } else {
            matches.join("\n")
        }))
    }
}

struct FileInfo;
#[async_trait]
impl Tool for FileInfo {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "file_info".into(),
            description: "Report size, line count, modified time and sha256 for a workspace file or directory.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let metadata = std::fs::metadata(&path)?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let mut value = json!({
            "path": path,
            "is_dir": metadata.is_dir(),
            "size": metadata.len(),
            "modified_unix": modified,
        });
        if metadata.is_file() {
            let bytes = std::fs::read(&path)?;
            value["sha256"] = json!(patch::sha256_hex(&bytes));
            value["lines"] = json!(String::from_utf8_lossy(&bytes).lines().count());
            value["binary"] = json!(bytes.contains(&0));
        }
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: value,
        })
    }
}

fn ignore_walker(root: &Path) -> ignore::Walk {
    WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_string_lossy().as_ref(),
                "target" | "node_modules" | ".git" | ".next" | "dist" | "build" | ".tv"
            )
        })
        .build()
}

struct SearchText;
#[async_trait]
impl Tool for SearchText {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "search_text".into(),
            description: "Search workspace text files with a regular expression. Respects .gitignore and skips build outputs.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"query":{"type":"string"},"path":{"type":"string"},"max_results":{"type":"integer"}},
                "required":["query"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let query = string_arg(&args, "query")?;
        let regex =
            Regex::new(&query).map_err(|error| TvError::Tool(format!("invalid regex: {error}")))?;
        let root = match optional_string(&args, "path") {
            Some(path) => context.policy.ensure_read(Path::new(&path))?,
            None => context.workspace.clone(),
        };
        let max = args
            .get("max_results")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 1000) as usize;
        let mut matches = Vec::new();
        let walker = WalkBuilder::new(&root)
            .hidden(false)
            .git_ignore(true)
            .filter_entry(|entry| {
                entry.file_name() != "target"
                    && entry.file_name() != "node_modules"
                    && entry.file_name() != ".git"
            })
            .build();
        for entry in walker {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            if std::fs::metadata(path)
                .map(|metadata| metadata.len() > 2_000_000)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            for (line_number, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    matches.push(format!(
                        "{}:{}:{}",
                        path.display(),
                        line_number + 1,
                        tv_core::util::truncate_chars(line, 300)
                    ));
                    if matches.len() >= max {
                        break;
                    }
                }
            }
            if matches.len() >= max {
                break;
            }
        }
        Ok(ok(if matches.is_empty() {
            "no matches".into()
        } else {
            matches.join("\n")
        }))
    }
}

struct WriteFile;
#[async_trait]
impl Tool for WriteFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "write_file".into(),
            description: "Create or replace a workspace text file. For existing files, pass expected_sha256 to avoid blind overwrites.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"path":{"type":"string"},"content":{"type":"string"},"expected_sha256":{"type":"string"}},
                "required":["path","content"],"additionalProperties":false
            }),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Elevated
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_write(Path::new(&string_arg(&args, "path")?))?;
        let content = string_arg(&args, "content")?;
        if path.exists() {
            if let Some(expected) = optional_string(&args, "expected_sha256") {
                let current = sha256_hex(&std::fs::read(&path)?);
                if !current.eq_ignore_ascii_case(&expected) {
                    return Err(TvError::Tool(format!("file changed since it was read; expected hash {expected}, current {current}")));
                }
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &content)?;
        Ok(ok(format!(
            "wrote {} bytes to {}",
            content.len(),
            path.display()
        )))
    }
}

struct RunCommand;
#[async_trait]
impl Tool for RunCommand {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "run_command".into(),
            description: "Run an allowed executable with an argument array. No shell interpolation. Use this for builds, tests and git. Network is not required.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"program":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"},"timeout_seconds":{"type":"integer"}},
                "required":["program"],"additionalProperties":false
            }),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, args: &Value) -> RiskLevel {
        let program = args.get("program").and_then(Value::as_str).unwrap_or("");
        let values: Vec<String> = args
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect();
        classify_command(program, &values)
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let program = string_arg(&args, "program")?;
        let values: Vec<String> = args
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect();
        let risk = context.policy.check_command(&program, &values)?;
        let cwd = match optional_string(&args, "cwd") {
            Some(cwd) => context.policy.ensure_read(Path::new(&cwd))?,
            None => context.workspace.clone(),
        };
        let timeout = args
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .clamp(1, 600);
        let output = sandbox::run(&program, &values, &cwd, timeout, &context.sandbox).await?;
        let value = json!({
            "program": program,
            "args": values,
            "cwd": cwd,
            "risk": risk,
            "success": output.success,
            "exit_code": output.code,
            "sandbox": output.backend,
            "stdout": tv_core::util::truncate_chars(&output.stdout, 100_000),
            "stderr": tv_core::util::truncate_chars(&output.stderr, 100_000),
        });
        Ok(ToolResult {
            ok: output.success,
            content: serde_json::to_string_pretty(&value)?,
            metadata: value,
        })
    }
}

struct GitStatus;
#[async_trait]
impl Tool for GitStatus {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_status".into(),
            description: "Show the workspace Git status in porcelain form.".into(),
            parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
        }
    }
    async fn execute(&self, _args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        Ok(ok(run_git(context, &["status", "--short"]).await?))
    }
}

struct GitDiff;
#[async_trait]
impl Tool for GitDiff {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_diff".into(),
            description: "Show the workspace Git diff. Optional path and staged flag.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"staged":{"type":"boolean"}},"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let mut command = tokio::process::Command::new("git");
        command.arg("diff");
        if args.get("staged").and_then(Value::as_bool).unwrap_or(false) {
            command.arg("--staged");
        }
        if let Some(path) = optional_string(&args, "path") {
            command.arg("--").arg(path);
        }
        let output = command
            .current_dir(&context.workspace)
            .output()
            .await
            .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
        if !output.status.success() {
            return Err(TvError::Tool(format!(
                "git failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        Ok(ok(tv_core::util::truncate_chars(
            &String::from_utf8_lossy(&output.stdout),
            200_000,
        )))
    }
}

async fn run_git(context: &ToolContext, args: &[&str]) -> TvResult<String> {
    let output = tokio::process::Command::new("git")
        .args(args)
        .current_dir(&context.workspace)
        .output()
        .await
        .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
    if !output.status.success() {
        return Err(TvError::Tool(format!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(tv_core::util::truncate_chars(
        &String::from_utf8_lossy(&output.stdout),
        200_000,
    ))
}

struct VaultaSearch;
#[async_trait]
impl Tool for VaultaSearch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name: "vaulta_search".into(), description: "Search the user's Vaulta command knowledge base. Read-only; never executes commands.".into(), parameters: json!({"type":"object","properties":{"query":{"type":"string"},"project":{"type":"string"},"limit":{"type":"integer"}},"required":["query"],"additionalProperties":false}) }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let query = string_arg(&args, "query")?;
        let project = optional_string(&args, "project");
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
        let result = context
            .integrations
            .vaulta
            .search(&query, project.as_deref(), limit)
            .await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&result)?,
            metadata: Value::Null,
        })
    }
}

struct TricsStatus;
#[async_trait]
impl Tool for TricsStatus {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name: "trics_status".into(), description: "Read TRICS project intelligence status (files, findings, Docker) without running a scan.".into(), parameters: json!({"type":"object","properties":{},"additionalProperties":false}) }
    }
    async fn execute(&self, _args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let value = context
            .integrations
            .trics
            .status_json(Some(&context.workspace))
            .await?;
        let summary = tv_integrations::trics::summarize_status(&value);
        let files = value.get("files").and_then(Value::as_u64).unwrap_or(0);
        let open = value
            .pointer("/findings/open")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let high = value
            .pointer("/findings/high")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let containers = value
            .pointer("/docker/containers")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let content = format!(
            "{summary}\nfiles={files} open_findings={open} high_findings={high} containers={containers}"
        );
        Ok(ToolResult {
            ok: true,
            content,
            metadata: Value::Null,
        })
    }
}

struct TricsSearch;
#[async_trait]
impl Tool for TricsSearch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "trics_search".into(),
            description: "Search the TRICS Atlas symbol/dependency graph.".into(),
            parameters: json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let query = string_arg(&args, "query")?;
        let value = context
            .integrations
            .trics
            .atlas_search(Some(&context.workspace), &query)
            .await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: Value::Null,
        })
    }
}

struct TricsImpact;
#[async_trait]
impl Tool for TricsImpact {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "trics_impact".into(),
            description: "Ask TRICS which components and tests are affected by a changed file."
                .into(),
            parameters: json!({"type":"object","properties":{"file":{"type":"string"}},"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let file = optional_string(&args, "file");
        let value = context
            .integrations
            .trics
            .impact(Some(&context.workspace), file.as_deref())
            .await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: Value::Null,
        })
    }
}

struct TechverseAnalyze;
#[async_trait]
impl Tool for TechverseAnalyze {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name: "techverse_analyze".into(), description: "Run the optional proprietary TechVerse `tech-debt` engine on a workspace path and return its JSON issues. Requires the external binary.".into(), parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"additionalProperties":false}) }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = match optional_string(&args, "path") {
            Some(path) => context.policy.ensure_read(Path::new(&path))?,
            None => context.workspace.clone(),
        };
        let report = context.integrations.techverse.analyze(&path).await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&report)?,
            metadata: Value::Null,
        })
    }
}

struct ReplayStatus;
#[async_trait]
impl Tool for ReplayStatus {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name: "replay_status".into(), description: "Check whether the local Replay collector is reachable and report its recording counts.".into(), parameters: json!({"type":"object","properties":{},"additionalProperties":false}) }
    }
    async fn execute(&self, _args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let value = context.integrations.replay.health().await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: Value::Null,
        })
    }
}

struct LoadSkill;
#[async_trait]
impl Tool for LoadSkill {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition { name: "load_skill".into(), description: "Load the full instructions of an installed skill by name. Use only when the short description is insufficient.".into(), parameters: json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"],"additionalProperties":false}) }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let name = string_arg(&args, "name")?;
        let skill = context
            .skills
            .get(&name)
            .ok_or_else(|| TvError::NotFound(format!("skill `{name}`")))?;
        Ok(ok(format!("# {}\n\n{}", skill.name, skill.body)))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tv_core::models::PermissionLevel;
    use tv_core::Config;

    fn context(temp: &tempfile::TempDir) -> ToolContext {
        let policy = WorkspacePolicy::new(temp.path(), PermissionLevel::WorkspaceWrite);
        let memory = MemoryStore::in_memory().unwrap();
        ToolContext {
            workspace: temp.path().to_path_buf(),
            policy,
            integrations: Integrations::from_config(&Config::default().integrations),
            memory: memory.clone(),
            skills: Arc::new(SkillRegistry::default()),
            sandbox: SandboxPolicy::from(&Config::default().security),
        }
    }

    #[tokio::test]
    async fn run_command_uses_the_sandbox_backend() {
        let temp = tempfile::tempdir().unwrap();
        let mut context = context(&temp);
        #[cfg(windows)]
        let (program, args) = ("cmd", json!(["/C", "echo sandboxed"]));
        #[cfg(not(windows))]
        let (program, args) = ("sh", json!(["-c", "echo sandboxed"]));
        context.policy.allowed_commands.push(program.into());
        let registry = ToolRegistry::builtin();
        let tool = registry.get("run_command").unwrap();
        let result = tool
            .execute(json!({"program": program, "args": args}), &context)
            .await
            .unwrap();
        assert!(result.ok, "{}", result.content);
        assert!(result.content.contains("sandbox"));
        assert!(result.content.contains("sandboxed"));
    }

    #[tokio::test]
    async fn write_and_read_stay_inside_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        let registry = ToolRegistry::builtin();
        let write = registry.get("write_file").unwrap();
        write
            .execute(json!({"path":"src/a.txt","content":"hello"}), &context)
            .await
            .unwrap();
        let read = registry.get("read_file").unwrap();
        let result = read
            .execute(json!({"path":"src/a.txt"}), &context)
            .await
            .unwrap();
        assert!(result.content.contains("hello"));
        assert!(read
            .execute(json!({"path":"../escape"}), &context)
            .await
            .is_err());
    }
}
