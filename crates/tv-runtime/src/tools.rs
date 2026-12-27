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
use tv_core::config::McpServerConfig;
use tv_core::models::{Plan, PlanTask, RiskLevel, TaskStatus, ToolDefinition, ToolResult};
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

/// Shared durable-plan holder. Tools update it during a run and the runtime
/// persists the final revision.
#[derive(Clone)]
pub struct PlanState {
    pub session_id: String,
    pub workspace: PathBuf,
    pub memory: MemoryStore,
    pub plan: Arc<Mutex<Option<Plan>>>,
}

impl PlanState {
    pub fn new(session_id: impl Into<String>, workspace: PathBuf, memory: MemoryStore) -> Self {
        Self {
            session_id: session_id.into(),
            workspace,
            memory,
            plan: Arc::new(Mutex::new(None)),
        }
    }

    pub fn current(&self) -> Option<Plan> {
        self.plan.lock().ok().and_then(|plan| plan.clone())
    }

    pub fn set(&self, plan: Option<Plan>) -> TvResult<()> {
        if let Some(plan) = &plan {
            self.memory.save_plan(plan)?;
        }
        *self
            .plan
            .lock()
            .map_err(|_| TvError::Tool("plan state lock poisoned".into()))? = plan;
        Ok(())
    }

    pub fn update_task(
        &self,
        task_id: &str,
        status: TaskStatus,
        note: Option<&str>,
    ) -> TvResult<Plan> {
        let plan = self
            .current()
            .ok_or_else(|| TvError::Tool("no active plan; call update_plan first".into()))?;
        let updated = self.memory.update_task(&plan.id, task_id, status, note)?;
        *self
            .plan
            .lock()
            .map_err(|_| TvError::Tool("plan state lock poisoned".into()))? = Some(updated.clone());
        Ok(updated)
    }
}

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
        registry.register(Arc::new(VaultaAdvise));
        registry.register(Arc::new(VaultaSearch));
        registry.register(Arc::new(TricsBrief));
        registry.register(Arc::new(TricsStatus));
        registry.register(Arc::new(TricsSearch));
        registry.register(Arc::new(TricsImpact));
        registry.register(Arc::new(TechverseAnalyze));
        registry.register(Arc::new(ReplayStatus));
        registry.register(Arc::new(ReplayDigest));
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
        let expected = optional_string(&args, "expected_sha256");
        if path.exists() && expected.is_none() {
            // A blind overwrite of an existing file is the most common cause of
            // lost work. Require either a hash anchor or the explicit
            // `overwrite` flag.
            if !args
                .get("overwrite")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Err(TvError::Tool(format!(
                    "{} already exists; pass expected_sha256 from read_file to replace it safely, or overwrite=true",
                    path.display()
                )));
            }
        }
        let previous = std::fs::read_to_string(&path).ok();
        let before = context
            .journal
            .as_ref()
            .map(|journal| journal.capture(&path));
        patch::atomic_write(&path, &content, expected.as_deref())?;
        let summary = match previous {
            Some(previous) => describe_change(&previous, &content),
            None => format!("created {} ({} bytes)", path.display(), content.len()),
        };
        let note = record_file_change(context, &path, "write", before);
        Ok(ok(format!(
            "{summary}\nsha256: {}{note}",
            patch::sha256_hex(content.as_bytes())
        )))
    }
}

fn describe_change(before: &str, after: &str) -> String {
    if before == after {
        return "no content change".into();
    }
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut first = 0usize;
    while first < old.len() && first < new.len() && old[first] == new[first] {
        first += 1;
    }
    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > first && new_end > first && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    let mut out = format!(
        "updated {}-{} -> {}-{} (-{} +{})",
        first + 1,
        old_end,
        first + 1,
        new_end,
        old_end - first,
        new_end - first
    );
    for line in old[first..old_end].iter().take(6) {
        out.push_str(&format!("\n- {line}"));
    }
    for line in new[first..new_end].iter().take(6) {
        out.push_str(&format!("\n+ {line}"));
    }
    out
}

struct EditFile;
#[async_trait]
impl Tool for EditFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "edit_file".into(),
            description: "Replace exact text in an existing file. Read the file first. Pass expected_sha256 to detect concurrent changes. Fails on ambiguous matches; use replace_all or more context.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string"},
                    "old_text":{"type":"string"},
                    "new_text":{"type":"string"},
                    "replace_all":{"type":"boolean"},
                    "expected_sha256":{"type":"string"}
                },
                "required":["path","old_text","new_text"],"additionalProperties":false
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
        if !path.is_file() {
            return Err(TvError::Tool(format!(
                "{} is not an existing file; use write_file to create it",
                path.display()
            )));
        }
        let expected = optional_string(&args, "expected_sha256");
        if let Some(expected) = &expected {
            let current = patch::sha256_hex(&std::fs::read(&path)?);
            if !current.eq_ignore_ascii_case(expected) {
                return Err(TvError::Tool(format!(
                    "stale edit rejected: {} changed since it was read (expected {}, current {current}); read it again",
                    path.display(),
                    expected
                )));
            }
        }
        let old_text = string_arg(&args, "old_text")?;
        let new_text = string_arg(&args, "new_text")?;
        let replace_all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let original = std::fs::read_to_string(&path)?;
        let updated = patch::replace_anchored(&original, &old_text, &new_text, replace_all)?;
        if original == updated {
            return Ok(ok("no change: replacement produced identical content"));
        }
        let before = context
            .journal
            .as_ref()
            .map(|journal| journal.capture(&path));
        patch::atomic_write(&path, &updated, expected.as_deref())?;
        let note = record_file_change(context, &path, "edit", before);
        Ok(ok(format!(
            "{}\n{}{note}",
            describe_change(&original, &updated),
            "read-after-write verified"
        )))
    }
}

struct EditLines;
#[async_trait]
impl Tool for EditLines {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "edit_lines".into(),
            description: "Replace 1-indexed line ranges using LINE:HASH anchors from read_file(hash_lines=true). Rejects stale anchors.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "path":{"type":"string"},
                    "edits":{"type":"array","minItems":1,"items":{
                        "type":"object",
                        "properties":{
                            "start_line":{"type":"integer","minimum":1},
                            "end_line":{"type":"integer","minimum":1},
                            "new_text":{"type":"string"},
                            "expected_hashes":{"type":"array","items":{"type":"string"}}
                        },
                        "required":["start_line","end_line","new_text"],
                        "additionalProperties":false
                    }},
                    "expected_sha256":{"type":"string"}
                },
                "required":["path","edits"],"additionalProperties":false
            }),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_write(Path::new(&string_arg(&args, "path")?))?;
        let original = std::fs::read_to_string(&path)?;
        let expected = optional_string(&args, "expected_sha256");
        if let Some(expected) = &expected {
            let current = patch::sha256_hex(original.as_bytes());
            if !current.eq_ignore_ascii_case(expected) {
                return Err(TvError::Tool(format!(
                    "stale edit rejected (expected {expected}, current {current})"
                )));
            }
        }
        let mut edits = Vec::new();
        for edit in args
            .get("edits")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Tool("missing array argument `edits`".into()))?
        {
            edits.push(LineEdit {
                start_line: edit.get("start_line").and_then(Value::as_u64).unwrap_or(0) as usize,
                end_line: edit.get("end_line").and_then(Value::as_u64).unwrap_or(0) as usize,
                new_text: edit
                    .get("new_text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                expected_hashes: edit
                    .get("expected_hashes")
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        }
        let updated = patch::apply_line_edits(&original, &edits)?;
        let before = context
            .journal
            .as_ref()
            .map(|journal| journal.capture(&path));
        patch::atomic_write(&path, &updated, expected.as_deref())?;
        let note = record_file_change(context, &path, "edit-lines", before);
        Ok(ok(format!(
            "edited {} line range(s) in {}\nsha256: {}{note}",
            edits.len(),
            path.display(),
            patch::sha256_hex(updated.as_bytes())
        )))
    }
}

struct ApplyPatch;
#[async_trait]
impl Tool for ApplyPatch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "apply_patch".into(),
            description: "Apply a unified diff (git diff format) to one or more workspace files. Context mismatches reject the whole patch; no partial writes.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"diff":{"type":"string"}},
                "required":["diff"],"additionalProperties":false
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
        let diff = string_arg(&args, "diff")?;
        let patches = patch::parse_unified_diff(&diff)?;
        // Validate every target before writing anything.
        let mut planned = Vec::new();
        for file in &patches {
            if file.path.is_empty() {
                return Err(TvError::Tool("patch has no target path".into()));
            }
            let path = context.policy.ensure_write(Path::new(&file.path))?;
            let original = if file.create {
                if path.exists() {
                    return Err(TvError::Tool(format!(
                        "patch creates {} but it already exists",
                        path.display()
                    )));
                }
                None
            } else {
                Some(std::fs::read_to_string(&path).map_err(|error| {
                    TvError::Tool(format!(
                        "cannot read {} for patching: {error}",
                        path.display()
                    ))
                })?)
            };
            let updated = patch::apply_file_patch(original.as_deref(), file)?;
            let before = context
                .journal
                .as_ref()
                .map(|journal| journal.capture(&path));
            planned.push((path, original, updated, file.delete, before));
        }
        let mut summary = Vec::new();
        for (path, original, updated, delete, before) in planned {
            if delete {
                if path.exists() {
                    std::fs::remove_file(&path)?;
                }
                let note = record_file_change(context, &path, "patch-delete", before);
                summary.push(format!("deleted {}{note}", path.display()));
            } else {
                patch::atomic_write(&path, &updated, None)?;
                let note = record_file_change(context, &path, "patch", before);
                summary.push(match original {
                    Some(original) => {
                        format!(
                            "{}: {}{note}",
                            path.display(),
                            describe_change(&original, &updated)
                        )
                    }
                    None => format!("created {}{note}", path.display()),
                });
            }
        }
        Ok(ok(summary.join("\n")))
    }
}

struct MoveFile;
#[async_trait]
impl Tool for MoveFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "move_file".into(),
            description:
                "Move or rename a workspace file. Refuses to overwrite an existing destination."
                    .into(),
            parameters: json!({"type":"object","properties":{"from":{"type":"string"},"to":{"type":"string"}},"required":["from","to"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Elevated
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let from = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "from")?))?;
        let to = context
            .policy
            .ensure_write(Path::new(&string_arg(&args, "to")?))?;
        if to.exists() {
            return Err(TvError::Tool(format!(
                "destination already exists: {}",
                to.display()
            )));
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&from, &to)?;
        Ok(ok(format!("moved {} -> {}", from.display(), to.display())))
    }
}

struct DeleteFile;
#[async_trait]
impl Tool for DeleteFile {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "delete_file".into(),
            description: "Delete one workspace file. Directories and paths outside the workspace are refused. Requires approval.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"expected_sha256":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Destructive
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_write(Path::new(&string_arg(&args, "path")?))?;
        if path.is_dir() {
            return Err(TvError::Tool(
                "delete_file refuses directories; delete files individually".into(),
            ));
        }
        if let Some(expected) = optional_string(&args, "expected_sha256") {
            let current = patch::sha256_hex(&std::fs::read(&path)?);
            if !current.eq_ignore_ascii_case(&expected) {
                return Err(TvError::Tool(format!(
                    "stale delete rejected (expected {expected}, current {current})"
                )));
            }
        }
        let before = context
            .journal
            .as_ref()
            .map(|journal| journal.capture(&path));
        std::fs::remove_file(&path)?;
        let note = record_file_change(context, &path, "delete", before);
        Ok(ok(format!("deleted {}{note}", path.display())))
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
        command.args(["-c", "core.fsmonitor=false", "diff"]);
        command.args(["--no-ext-diff", "--no-textconv"]);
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
    // These run without approval, so the repository's own Git config must not
    // be able to start a program through them.
    let output = tokio::process::Command::new("git")
        .args(["-c", "core.fsmonitor=false"])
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

struct GitLog;
#[async_trait]
impl Tool for GitLog {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_log".into(),
            description: "Show recent commit subjects, optionally for one path.".into(),
            parameters: json!({"type":"object","properties":{"limit":{"type":"integer","minimum":1,"maximum":100},"path":{"type":"string"}},"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100)
            .to_string();
        let mut command = vec!["log", "--oneline", "--decorate", "-n", limit.as_str()];
        let path = optional_string(&args, "path");
        if let Some(path) = &path {
            context.policy.ensure_read(Path::new(path))?;
            command.push("--");
            command.push(path);
        }
        Ok(ok(run_git(context, &command).await?))
    }
}

struct GitShow;
#[async_trait]
impl Tool for GitShow {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_show".into(),
            description:
                "Show one commit with stat and patch, or the staged diff when rev is `:0`.".into(),
            parameters: json!({"type":"object","properties":{"rev":{"type":"string"},"path":{"type":"string"}},"required":["rev"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let rev = string_arg(&args, "rev")?;
        if rev.starts_with('-') {
            return Err(TvError::Tool("git_show rev must not be an option".into()));
        }
        let mut command = vec![
            "show",
            "--stat",
            "--patch",
            "--no-ext-diff",
            "--no-textconv",
        ];
        let path = optional_string(&args, "path");
        command.push(rev.as_str());
        if let Some(path) = &path {
            context.policy.ensure_read(Path::new(path))?;
            command.push("--");
            command.push(path);
        }
        Ok(ok(run_git(context, &command).await?))
    }
}

fn validate_branch_name(name: &str) -> TvResult<()> {
    let valid = !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.contains(' ')
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '/' | '-' | '_' | '.')
        })
        && !name.ends_with('/')
        && !name.ends_with(".lock");
    if valid {
        Ok(())
    } else {
        Err(TvError::Tool(format!("invalid branch name `{name}`")))
    }
}

struct GitBranch;
#[async_trait]
impl Tool for GitBranch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_branch".into(),
            description: "List local branches or create a new branch without checking it out."
                .into(),
            parameters: json!({"type":"object","properties":{"action":{"type":"string","enum":["list","create"]},"name":{"type":"string"}},"required":["action"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, args: &Value) -> bool {
        args.get("action").and_then(Value::as_str) == Some("create")
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        match string_arg(&args, "action")?.as_str() {
            "list" => Ok(ok(run_git(
                context,
                &["branch", "--format=%(refname:short)"],
            )
            .await?)),
            "create" => {
                let name = string_arg(&args, "name")?;
                validate_branch_name(&name)?;
                run_git(context, &["branch", name.as_str()]).await?;
                Ok(ok(format!("created branch {name}")))
            }
            other => Err(TvError::Tool(format!(
                "unsupported git_branch action `{other}`"
            ))),
        }
    }
}

struct GitCheckout;
#[async_trait]
impl Tool for GitCheckout {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_checkout".into(),
            description: "Check out a local branch, or create it with create=true. Refuses to discard uncommitted changes.".into(),
            parameters: json!({"type":"object","properties":{"branch":{"type":"string"},"create":{"type":"boolean"}},"required":["branch"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Elevated
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let branch = string_arg(&args, "branch")?;
        validate_branch_name(&branch)?;
        let status = run_git(context, &["status", "--porcelain"]).await?;
        if !status.trim().is_empty() {
            return Err(TvError::Tool(
                "working tree has uncommitted changes; commit or stash them before checkout".into(),
            ));
        }
        let create = args.get("create").and_then(Value::as_bool).unwrap_or(false);
        let output = if create {
            run_git(context, &["checkout", "-b", branch.as_str()]).await?
        } else {
            run_git(context, &["checkout", branch.as_str()]).await?
        };
        Ok(ok(format!("{output}\nchecked out {branch}")))
    }
}

struct GitStage;
#[async_trait]
impl Tool for GitStage {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_stage".into(),
            description: "Stage specific workspace paths. Never stages the whole tree implicitly."
                .into(),
            parameters: json!({"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["paths"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let paths = args
            .get("paths")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Tool("missing array argument `paths`".into()))?;
        let mut command = vec!["add".to_string(), "--".to_string()];
        for path in paths.iter().filter_map(Value::as_str) {
            context.policy.ensure_read(Path::new(path))?;
            command.push(path.to_string());
        }
        if command.len() <= 2 {
            return Err(TvError::Tool("no paths to stage".into()));
        }
        let refs = command.iter().map(String::as_str).collect::<Vec<_>>();
        run_git(context, &refs).await?;
        Ok(ok(format!("staged {}", command[2..].join(", "))))
    }
}

struct GitUnstage;
#[async_trait]
impl Tool for GitUnstage {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_unstage".into(),
            description: "Unstage specific paths.".into(),
            parameters: json!({"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["paths"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let paths = args
            .get("paths")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Tool("missing array argument `paths`".into()))?;
        let mut command = vec![
            "restore".to_string(),
            "--staged".to_string(),
            "--".to_string(),
        ];
        for path in paths.iter().filter_map(Value::as_str) {
            command.push(path.to_string());
        }
        let refs = command.iter().map(String::as_str).collect::<Vec<_>>();
        run_git(context, &refs).await?;
        Ok(ok(format!("unstaged {}", command[3..].join(", "))))
    }
}

struct GitCommit;
#[async_trait]
impl Tool for GitCommit {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_commit".into(),
            description: "Commit staged changes (optionally staging the given paths first) and return the new SHA. Never amends or rewrites history.".into(),
            parameters: json!({
                "type":"object",
                "properties":{"message":{"type":"string","minLength":3},"paths":{"type":"array","items":{"type":"string"}}},
                "required":["message"],"additionalProperties":false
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
        let message = string_arg(&args, "message")?;
        if let Some(paths) = args.get("paths").and_then(Value::as_array) {
            let mut add = vec!["add".to_string(), "--".to_string()];
            for path in paths.iter().filter_map(Value::as_str) {
                context.policy.ensure_read(Path::new(path))?;
                add.push(path.to_string());
            }
            if add.len() > 2 {
                let refs = add.iter().map(String::as_str).collect::<Vec<_>>();
                run_git(context, &refs).await?;
            }
        }
        let output = run_git(context, &["commit", "-m", message.as_str()]).await?;
        let sha = run_git(context, &["rev-parse", "--short", "HEAD"]).await?;
        Ok(ok(format!("{}committed {}", output, sha.trim())))
    }
}

struct GitWorktree;
#[async_trait]
impl Tool for GitWorktree {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "git_worktree".into(),
            description: "List, add or remove Git worktrees for isolated parallel work. Add uses a detached HEAD by default.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "action":{"type":"string","enum":["list","add","remove"]},
                    "path":{"type":"string"},
                    "rev":{"type":"string"}
                },
                "required":["action"],"additionalProperties":false
            }),
        }
    }
    fn requires_approval(&self, args: &Value) -> bool {
        args.get("action").and_then(Value::as_str) != Some("list")
    }
    fn risk(&self, args: &Value) -> RiskLevel {
        match args.get("action").and_then(Value::as_str) {
            Some("remove") => RiskLevel::Destructive,
            Some("add") => RiskLevel::Elevated,
            _ => RiskLevel::Normal,
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        match string_arg(&args, "action")?.as_str() {
            "list" => Ok(ok(
                run_git(context, &["worktree", "list", "--porcelain"]).await?
            )),
            "add" => {
                let path = string_arg(&args, "path")?;
                let resolved = context.policy.ensure_write(Path::new(&path))?;
                if resolved.exists() {
                    return Err(TvError::Tool(format!(
                        "worktree path already exists: {}",
                        resolved.display()
                    )));
                }
                let rev = optional_string(&args, "rev").unwrap_or_else(|| "HEAD".into());
                if rev.starts_with('-') {
                    return Err(TvError::Tool("rev must not be an option".into()));
                }
                let output = run_git(
                    context,
                    &["worktree", "add", "--detach", path.as_str(), rev.as_str()],
                )
                .await?;
                Ok(ok(output))
            }
            "remove" => {
                let path = string_arg(&args, "path")?;
                let resolved = context.policy.ensure_write(Path::new(&path))?;
                let output = run_git(
                    context,
                    &["worktree", "remove", "--force", &resolved.to_string_lossy()],
                )
                .await?;
                Ok(ok(output))
            }
            other => Err(TvError::Tool(format!(
                "unsupported git_worktree action `{other}`"
            ))),
        }
    }
}

struct Remember;
#[async_trait]
impl Tool for Remember {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "remember".into(),
            description: "Persist one durable engineering fact (decision, convention, known bug, useful command, failed approach) to project memory. Do not store transient tool output.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "content":{"type":"string","minLength":8},
                    "kind":{"type":"string","enum":["preference","architecture","convention","decision","solution","bug","failed-approach","command","workflow","discovery"]},
                    "tags":{"type":"array","items":{"type":"string"}}
                },
                "required":["content"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let content = string_arg(&args, "content")?;
        let kind = optional_string(&args, "kind").unwrap_or_else(|| "discovery".into());
        let tags = args
            .get("tags")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let project = context
            .workspace
            .file_name()
            .and_then(|value| value.to_str());
        let existing = context
            .memory
            .search_memories(project, &content.chars().take(80).collect::<String>(), 5)
            .unwrap_or_default();
        if existing
            .iter()
            .any(|record| record.content.trim() == content.trim())
        {
            return Ok(ok("memory already recorded"));
        }
        let record =
            context
                .memory
                .add_memory(project, &kind, content.trim(), "agent", 0.7, &tags)?;
        Ok(ToolResult {
            ok: true,
            content: format!(
                "remembered {} as {} ({})",
                record.id, record.kind, record.content
            ),
            metadata: json!({"id": record.id, "kind": record.kind}),
        })
    }
}

struct VaultaAdvise;
#[async_trait]
impl Tool for VaultaAdvise {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "vaulta_advise".into(),
            description: "Start here for operational procedure. Returns one compact, token-budgeted Vaulta context bundle: best workflow, reusable commands, templates with missing variables, risks and suggested next lookups. Read-only; never executes commands.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "task":{"type":"string","description":"What you are trying to do, in natural language."},
                    "project":{"type":"string"},
                    "technology":{"type":"string"},
                    "budget":{"type":"integer","minimum":200,"maximum":8000},
                    "limit":{"type":"integer","minimum":1,"maximum":20}
                },
                "required":["task"],
                "additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let task = string_arg(&args, "task")?;
        let project = optional_string(&args, "project");
        let technology = optional_string(&args, "technology");
        let budget = args.get("budget").and_then(Value::as_u64).unwrap_or(1200) as usize;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
        let value = context
            .integrations
            .vaulta
            .advise(
                &task,
                project.as_deref(),
                technology.as_deref(),
                budget,
                limit,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: json!({"schema":"vaulta.advise/v1"}),
        })
    }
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

struct TricsBrief;
#[async_trait]
impl Tool for TricsBrief {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "trics_brief".into(),
            description: "Start here for repository understanding. Returns one compact, token-budgeted TRICS briefing: relevant files/symbols, impact, hotspots, tests, findings, architecture violations and next queries. Uses the existing Atlas index; never executes project code.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "task":{"type":"string","description":"Task or change intent used to rank relevant code."},
                    "budget":{"type":"integer","minimum":200,"maximum":8000},
                    "files":{"type":"integer","minimum":1,"maximum":30}
                },
                "required":["task"],
                "additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let task = string_arg(&args, "task")?;
        let budget = args.get("budget").and_then(Value::as_u64).unwrap_or(1600) as usize;
        let files = args.get("files").and_then(Value::as_u64).unwrap_or(8) as usize;
        let value = context
            .integrations
            .trics
            .brief(Some(&context.workspace), &task, budget, files)
            .await?;
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: json!({"schema":"trics.brief/v1"}),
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

struct ReplayDigest;
#[async_trait]
impl Tool for ReplayDigest {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "replay_digest".into(),
            description: "Start here for captured failures. Returns one compact Replay incident digest: first observed error, grouped failure signatures, slow spans, trace shape and suggested evidence checks. Uses the latest recording unless recording_id is given. Structural evidence only; not causal proof.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "recording_id":{"type":"string","description":"Optional recording id; defaults to the latest recording."},
                    "budget":{"type":"integer","minimum":200,"maximum":8000}
                },
                "additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let id = optional_string(&args, "recording_id");
        let budget = args.get("budget").and_then(Value::as_u64).unwrap_or(1200) as usize;
        let value = match id.as_deref() {
            Some(id) => context.integrations.replay.digest(id, budget).await?,
            None => context.integrations.replay.latest_digest(budget).await?,
        };
        Ok(ToolResult {
            ok: true,
            content: serde_json::to_string_pretty(&value)?,
            metadata: json!({"schema":"replay.digest/v1"}),
        })
    }
}

struct UpdatePlan;
#[async_trait]
impl Tool for UpdatePlan {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "update_plan".into(),
            description: "Persist the durable task plan for this session. Call before substantial multi-step work, then update task status as you complete each item. Existing tasks keep their id when the title matches.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "goal":{"type":"string"},
                    "tasks":{"type":"array","minItems":1,"items":{
                        "type":"object",
                        "properties":{
                            "title":{"type":"string"},
                            "description":{"type":"string"},
                            "acceptance":{"type":"array","items":{"type":"string"}},
                            "dependencies":{"type":"array","items":{"type":"string"}},
                            "agent":{"type":"string"},
                            "files":{"type":"array","items":{"type":"string"}},
                            "status":{"type":"string","enum":["pending","in-progress","blocked","completed","abandoned"]}
                        },
                        "required":["title"],"additionalProperties":false
                    }}
                },
                "required":["tasks"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let existing = context.plan.current();
        let mut plan = match existing {
            Some(plan) => plan,
            None => Plan::new(
                context.plan.session_id.clone(),
                context.workspace.display().to_string(),
                optional_string(&args, "goal").unwrap_or_else(|| "engineering task".into()),
            ),
        };
        if let Some(goal) = optional_string(&args, "goal") {
            if !goal.trim().is_empty() {
                plan.goal = goal.trim().to_string();
            }
        }
        let items = args
            .get("tasks")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Tool("missing array argument `tasks`".into()))?;
        let previous = plan.tasks.clone();
        let mut next = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                return Err(TvError::Tool(format!(
                    "tasks[{index}].title must not be empty"
                )));
            }
            let prior = previous
                .iter()
                .find(|task| task.title.eq_ignore_ascii_case(&title));
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .and_then(parse_task_status)
                .unwrap_or_else(|| prior.map(|task| task.status).unwrap_or_default());
            let strings = |name: &str| -> Vec<String> {
                item.get(name)
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            next.push(PlanTask {
                id: prior
                    .map(|task| task.id.clone())
                    .unwrap_or_else(|| format!("task-{}", index + 1)),
                title,
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                acceptance: strings("acceptance"),
                dependencies: strings("dependencies"),
                agent: item
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                files: strings("files"),
                status,
                notes: prior.map(|task| task.notes.clone()).unwrap_or_default(),
            });
        }
        plan.tasks = next;
        plan.updated_at = chrono::Utc::now();
        plan.revision += 1;
        if plan.tasks.iter().all(|task| task.status.is_done()) {
            plan.status = tv_core::models::PlanStatus::Completed;
        } else {
            plan.status = tv_core::models::PlanStatus::Active;
        }
        context.plan.set(Some(plan.clone()))?;
        let lines = plan
            .tasks
            .iter()
            .map(|task| format!("- [{}] {} ({})", task.status.label(), task.title, task.id))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ok(format!(
            "plan {} (rev {}) {}: {}\n{}",
            plan.id,
            plan.revision,
            plan.status.label(),
            plan.goal,
            lines
        )))
    }
}

fn parse_task_status(value: &str) -> Option<TaskStatus> {
    Some(match value {
        "pending" => TaskStatus::Pending,
        "in-progress" | "in_progress" => TaskStatus::InProgress,
        "blocked" => TaskStatus::Blocked,
        "completed" => TaskStatus::Completed,
        "abandoned" => TaskStatus::Abandoned,
        _ => return None,
    })
}

struct TaskUpdate;
#[async_trait]
impl Tool for TaskUpdate {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "task_update".into(),
            description: "Update one durable plan task status with an optional evidence note."
                .into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "task_id":{"type":"string"},
                    "status":{"type":"string","enum":["pending","in-progress","blocked","completed","abandoned"]},
                    "note":{"type":"string"}
                },
                "required":["task_id","status"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let task_id = string_arg(&args, "task_id")?;
        let status = string_arg(&args, "status")?;
        let status = parse_task_status(&status)
            .ok_or_else(|| TvError::Tool(format!("unknown task status `{status}`")))?;
        let note = optional_string(&args, "note");
        let plan = context
            .plan
            .update_task(&task_id, status, note.as_deref())?;
        Ok(ok(format!(
            "{} -> {} | plan {}",
            task_id,
            status.label(),
            plan.completion_report()
        )))
    }
}

struct TaskList;
#[async_trait]
impl Tool for TaskList {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "task_list".into(),
            description: "Show the current durable plan and task ids.".into(),
            parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
        }
    }
    async fn execute(&self, _args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        match context.plan.current() {
            Some(plan) => Ok(ToolResult {
                ok: true,
                content: serde_json::to_string_pretty(&plan)?,
                metadata: serde_json::to_value(&plan)?,
            }),
            None => Ok(ok(
                "no plan for this session; call update_plan to create one",
            )),
        }
    }
}

struct LspDiagnostics;
#[async_trait]
impl Tool for LspDiagnostics {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_diagnostics".into(),
            description: "Ask the language server for diagnostics on one file. Use after edits when a server is available; a missing server is reported, not hidden.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context.lsp.diagnostics(&path).await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 80_000),
            metadata: value,
        })
    }
}

struct LspDefinition;
#[async_trait]
impl Tool for LspDefinition {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_definition".into(),
            description: "Find the definition at a 1-based line and character.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1}},"required":["path","line","character"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context
            .lsp
            .definition(
                &path,
                args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                args.get("character").and_then(Value::as_u64).unwrap_or(1) as u32,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 40_000),
            metadata: value,
        })
    }
}

struct LspReferences;
#[async_trait]
impl Tool for LspReferences {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_references".into(),
            description: "Find all references at a 1-based line and character.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1}},"required":["path","line","character"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context
            .lsp
            .references(
                &path,
                args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                args.get("character").and_then(Value::as_u64).unwrap_or(1) as u32,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 80_000),
            metadata: value,
        })
    }
}

struct LspHover;
#[async_trait]
impl Tool for LspHover {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_hover".into(),
            description: "Show the language server hover (type, docs) at a 1-based position."
                .into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1}},"required":["path","line","character"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context
            .lsp
            .hover(
                &path,
                args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                args.get("character").and_then(Value::as_u64).unwrap_or(1) as u32,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 40_000),
            metadata: value,
        })
    }
}

struct LspSymbols;
#[async_trait]
impl Tool for LspSymbols {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_symbols".into(),
            description: "List document symbols (functions, types, methods) for one file.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context.lsp.symbols(&path).await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 60_000),
            metadata: value,
        })
    }
}

struct LspRename;
#[async_trait]
impl Tool for LspRename {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_rename".into(),
            description: "Ask the language server for a workspace edit renaming the symbol at a 1-based position. Returns edits; nothing is written automatically.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1},"new_name":{"type":"string","minLength":1}},"required":["path","line","character","new_name"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context
            .lsp
            .rename(
                &path,
                args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                args.get("character").and_then(Value::as_u64).unwrap_or(1) as u32,
                &string_arg(&args, "new_name")?,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 80_000),
            metadata: value,
        })
    }
}

struct LspCodeActions;
#[async_trait]
impl Tool for LspCodeActions {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_code_actions".into(),
            description:
                "List language-server code actions at a 1-based position (quick fixes, refactors)."
                    .into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"character":{"type":"integer","minimum":1}},"required":["path","line","character"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context
            .lsp
            .code_actions(
                &path,
                args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32,
                args.get("character").and_then(Value::as_u64).unwrap_or(1) as u32,
            )
            .await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 60_000),
            metadata: value,
        })
    }
}

struct LspFormat;
#[async_trait]
impl Tool for LspFormat {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_format".into(),
            description: "Ask the language server for formatting edits. With apply=true the edits are written atomically (requires approval).".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"apply":{"type":"boolean"}},"required":["path"],"additionalProperties":false}),
        }
    }
    fn requires_approval(&self, args: &Value) -> bool {
        args.get("apply").and_then(Value::as_bool).unwrap_or(false)
    }
    fn risk(&self, args: &Value) -> RiskLevel {
        if args.get("apply").and_then(Value::as_bool).unwrap_or(false) {
            RiskLevel::Elevated
        } else {
            RiskLevel::Normal
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
        let path = if apply {
            context
                .policy
                .ensure_write(Path::new(&string_arg(&args, "path")?))?
        } else {
            context
                .policy
                .ensure_read(Path::new(&string_arg(&args, "path")?))?
        };
        let value = context.lsp.formatting(&path).await?;
        if !apply {
            return Ok(ToolResult {
                ok: true,
                content: tv_core::util::truncate_chars(
                    &serde_json::to_string_pretty(&value)?,
                    120_000,
                ),
                metadata: value,
            });
        }
        let edits = value.as_array().cloned().unwrap_or_default();
        if edits.is_empty() {
            return Ok(ok("language server returned no formatting edits"));
        }
        let original = std::fs::read_to_string(&path)?;
        let updated = crate::lsp::apply_text_edits(&original, &edits)?;
        if original == updated {
            return Ok(ok("formatting produced no change"));
        }
        let before = context
            .journal
            .as_ref()
            .map(|journal| journal.capture(&path));
        patch::atomic_write(
            &path,
            &updated,
            Some(&patch::sha256_hex(original.as_bytes())),
        )?;
        let note = record_file_change(context, &path, "format", before);
        Ok(ok(format!(
            "applied {} formatting edit(s) to {}{note}",
            edits.len(),
            path.display()
        )))
    }
}

struct LspWorkspaceDiagnostics;
#[async_trait]
impl Tool for LspWorkspaceDiagnostics {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "lsp_workspace_diagnostics".into(),
            description: "Request workspace diagnostics through LSP 3.17 using a representative file path. Servers without pull diagnostics return a clear error.".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let path = context
            .policy
            .ensure_read(Path::new(&string_arg(&args, "path")?))?;
        let value = context.lsp.workspace_diagnostics(&path).await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 160_000),
            metadata: value,
        })
    }
}

struct DelegateAgent;
#[async_trait]
impl Tool for DelegateAgent {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "delegate_agent".into(),
            description: "Delegate independent work to specialised subagents. Read-only roles (explorer, reviewer, researcher, security, planner) share the workspace. Write roles run in isolated Git worktrees and return a patch for review. Provide either role+task or a tasks array for parallel independent work.".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "role":{"type":"string","enum":["planner","coder","reviewer","fast","explorer","debugger","summarizer","commit","vision"]},
                    "task":{"type":"string"},
                    "isolate":{"type":"boolean"},
                    "profile":{"type":"string"},
                    "max_iterations":{"type":"integer","minimum":1},
                    "tasks":{"type":"array","maxItems":4,"items":{
                        "type":"object",
                        "properties":{
                            "role":{"type":"string","enum":["planner","coder","reviewer","fast","explorer","debugger","summarizer","commit","vision"]},
                            "task":{"type":"string"},
                            "isolate":{"type":"boolean"},
                            "profile":{"type":"string"},
                            "max_iterations":{"type":"integer","minimum":1}
                        },
                        "required":["role","task"],"additionalProperties":false
                    }}
                },
                "additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let Some(factory) = &context.subagents else {
            return Ok(ToolResult {
                ok: false,
                content:
                    "delegation is disabled for this agent (max_delegations = 0 or a subagent run)"
                        .into(),
                metadata: Value::Null,
            });
        };
        let requests: Vec<SubagentRequest> =
            if let Some(tasks) = args.get("tasks").and_then(Value::as_array) {
                let mut requests = Vec::new();
                for item in tasks.iter().take(4) {
                    requests.push(parse_subagent_request(item, true)?);
                }
                requests
            } else {
                vec![parse_subagent_request(&args, false)?]
            };
        if requests.is_empty() {
            return Err(TvError::Tool("no subagent requests supplied".into()));
        }
        let requested = requests.len() as u32;
        let left = context
            .delegations_left
            .load(std::sync::atomic::Ordering::SeqCst);
        if left < requested {
            return Ok(ToolResult {
                ok: false,
                content: format!(
                    "delegation budget exhausted: {requested} requested, {left} remaining. Do the work yourself or finish the task."
                ),
                metadata: Value::Null,
            });
        }
        context
            .delegations_left
            .fetch_sub(requested, std::sync::atomic::Ordering::SeqCst);
        let results = if requests.len() == 1 {
            vec![
                factory
                    .run(requests.into_iter().next().expect("one request"))
                    .await,
            ]
        } else {
            factory.run_parallel(requests, 4).await
        };
        let mut rendered = Vec::new();
        let mut all_ok = true;
        for result in results {
            match result {
                Ok(result) => {
                    if result.status != "completed" {
                        all_ok = false;
                    }
                    let mut text = format!(
                        "### {} [{}] model {}\nstatus: {}\nisolated: {}\n{}",
                        result.role.label(),
                        result.profile,
                        result.model,
                        result.status,
                        result.isolated,
                        tv_core::util::truncate_chars(&result.answer, 12_000)
                    );
                    if let Some(patch) = &result.patch {
                        if !patch.trim().is_empty() {
                            text.push_str(&format!(
                                "\n\nPatch (review before applying):\n```diff\n{}\n```",
                                tv_core::util::truncate_chars(patch, 60_000)
                            ));
                        }
                    }
                    if let Some(worktree) = &result.worktree {
                        text.push_str(&format!("\nworktree: {worktree}"));
                    }
                    if let Some(error) = &result.error {
                        text.push_str(&format!("\nerror: {error}"));
                    }
                    rendered.push(text);
                }
                Err(error) => {
                    all_ok = false;
                    rendered.push(format!("subagent failed: {error}"));
                }
            }
        }
        Ok(ToolResult {
            ok: all_ok,
            content: rendered.join("\n\n"),
            metadata: Value::Null,
        })
    }
}

fn parse_subagent_request(args: &Value, require_role: bool) -> TvResult<SubagentRequest> {
    let role = args
        .get("role")
        .and_then(Value::as_str)
        .and_then(tv_core::models::AgentRole::parse)
        .ok_or_else(|| {
            TvError::Tool(format!(
                "missing or unknown `role`{}",
                if require_role { " in tasks[]" } else { "" }
            ))
        })?;
    let task = args
        .get("task")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|task| !task.is_empty())
        .ok_or_else(|| TvError::Tool("missing non-empty `task`".into()))?;
    Ok(SubagentRequest {
        role,
        task: task.to_string(),
        profile: args
            .get("profile")
            .and_then(Value::as_str)
            .map(str::to_string),
        isolate: args.get("isolate").and_then(Value::as_bool),
        max_iterations: args
            .get("max_iterations")
            .and_then(Value::as_u64)
            .map(|value| value as u32),
        model: None,
    })
}

fn mcp_server_config<'a>(context: &'a ToolContext, name: &str) -> TvResult<&'a McpServerConfig> {
    context.mcp_servers.get(name).ok_or_else(|| {
        TvError::NotFound(format!(
            "MCP server `{name}`; configured: {}",
            context
                .mcp_servers
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })
}

struct McpListResources;
#[async_trait]
impl Tool for McpListResources {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "mcp_list_resources".into(),
            description: "List resources exposed by configured MCP servers (or one named server)."
                .into(),
            parameters: json!({"type":"object","properties":{"server":{"type":"string"}},"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let servers: Vec<(String, McpServerConfig)> = match optional_string(&args, "server") {
            Some(name) => vec![(name.clone(), mcp_server_config(context, &name)?.clone())],
            None => context
                .mcp_servers
                .iter()
                .map(|(name, config)| (name.clone(), config.clone()))
                .collect(),
        };
        let mut output = serde_json::Map::new();
        for (name, config) in servers {
            let result = match crate::mcp::McpClient::connect(&name, &config).await {
                Ok(mut client) => client.list_resources().await,
                Err(error) => Err(error),
            };
            output.insert(
                name,
                match result {
                    Ok(value) => value,
                    Err(error) => json!({"error": error.to_string()}),
                },
            );
        }
        let value = Value::Object(output);
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 80_000),
            metadata: value,
        })
    }
}

struct McpReadResource;
#[async_trait]
impl Tool for McpReadResource {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "mcp_read_resource".into(),
            description: "Read one MCP resource by server name and URI.".into(),
            parameters: json!({"type":"object","properties":{"server":{"type":"string"},"uri":{"type":"string"}},"required":["server","uri"],"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let name = string_arg(&args, "server")?;
        let uri = string_arg(&args, "uri")?;
        let config = mcp_server_config(context, &name)?;
        let mut client = crate::mcp::McpClient::connect(&name, config).await?;
        let value = client.read_resource(&uri).await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 120_000),
            metadata: value,
        })
    }
}

struct McpListPrompts;
#[async_trait]
impl Tool for McpListPrompts {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "mcp_list_prompts".into(),
            description: "List prompts exposed by configured MCP servers (or one named server)."
                .into(),
            parameters: json!({"type":"object","properties":{"server":{"type":"string"}},"additionalProperties":false}),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let servers: Vec<(String, McpServerConfig)> = match optional_string(&args, "server") {
            Some(name) => vec![(name.clone(), mcp_server_config(context, &name)?.clone())],
            None => context
                .mcp_servers
                .iter()
                .map(|(name, config)| (name.clone(), config.clone()))
                .collect(),
        };
        let mut output = serde_json::Map::new();
        for (name, config) in servers {
            let result = match crate::mcp::McpClient::connect(&name, &config).await {
                Ok(mut client) => client.list_prompts().await,
                Err(error) => Err(error),
            };
            output.insert(
                name,
                match result {
                    Ok(value) => value,
                    Err(error) => json!({"error": error.to_string()}),
                },
            );
        }
        let value = Value::Object(output);
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 80_000),
            metadata: value,
        })
    }
}

struct McpGetPrompt;
#[async_trait]
impl Tool for McpGetPrompt {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "mcp_get_prompt".into(),
            description: "Fetch one MCP prompt by server, name and optional arguments object."
                .into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "server":{"type":"string"},
                    "name":{"type":"string"},
                    "arguments":{"type":"object"}
                },
                "required":["server","name"],"additionalProperties":false
            }),
        }
    }
    async fn execute(&self, args: Value, context: &ToolContext) -> TvResult<ToolResult> {
        let server = string_arg(&args, "server")?;
        let name = string_arg(&args, "name")?;
        let arguments = args
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()));
        let config = mcp_server_config(context, &server)?;
        let mut client = crate::mcp::McpClient::connect(&server, config).await?;
        let value = client.get_prompt(&name, arguments).await?;
        Ok(ToolResult {
            ok: true,
            content: tv_core::util::truncate_chars(&serde_json::to_string_pretty(&value)?, 120_000),
            metadata: value,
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
            plan: PlanState::new("test-session", temp.path().to_path_buf(), memory.clone()),
            lsp: LspManager::new(temp.path(), tv_core::config::LspConfig::default()),
            subagents: None,
            delegations_left: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            journal: Some(FileJournal::new(memory.clone(), "test-run", "test-session")),
            mcp_servers: BTreeMap::new(),
        }
    }

    #[test]
    fn knowledge_context_tools_are_registered() {
        let registry = ToolRegistry::builtin();
        for name in ["vaulta_advise", "trics_brief", "replay_digest"] {
            assert!(registry.get(name).is_some(), "missing tool {name}");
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
    async fn write_requires_an_anchor_for_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        let registry = ToolRegistry::builtin();
        let write = registry.get("write_file").unwrap();
        std::fs::write(temp.path().join("a.txt"), "old").unwrap();
        let error = write
            .execute(json!({"path":"a.txt","content":"blind"}), &context)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("expected_sha256"));
        let hash = patch::sha256_hex(b"old");
        write
            .execute(
                json!({"path":"a.txt","content":"new","expected_sha256":hash}),
                &context,
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join("a.txt")).unwrap(),
            "new"
        );
    }

    #[tokio::test]
    async fn file_tools_record_undoable_changes() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        let registry = ToolRegistry::builtin();
        registry
            .get("write_file")
            .unwrap()
            .execute(json!({"path":"created.txt","content":"hello"}), &context)
            .await
            .unwrap();
        let changes = context.memory.list_file_changes("test-run", 10).unwrap();
        assert_eq!(changes.len(), 1);
        assert!(!changes[0].before_exists);
        let report = crate::journal::undo_run(&context.memory, temp.path(), "test-run").unwrap();
        assert_eq!(report.removed, vec!["created.txt"]);
        assert!(!temp.path().join("created.txt").exists());
    }

    #[tokio::test]
    async fn edit_file_rejects_stale_content_and_edits_fresh_content() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        let registry = ToolRegistry::builtin();
        std::fs::write(temp.path().join("a.txt"), "alpha\nbeta\n").unwrap();
        let edit = registry.get("edit_file").unwrap();
        let stale = edit
            .execute(
                json!({
                    "path":"a.txt",
                    "old_text":"beta",
                    "new_text":"gamma",
                    "expected_sha256": patch::sha256_hex(b"something else")
                }),
                &context,
            )
            .await
            .unwrap_err();
        assert!(stale.to_string().contains("stale edit"));
        let hash = patch::sha256_hex(b"alpha\nbeta\n");
        edit.execute(
            json!({
                "path":"a.txt",
                "old_text":"beta",
                "new_text":"gamma",
                "expected_sha256": hash
            }),
            &context,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join("a.txt")).unwrap(),
            "alpha\ngamma\n"
        );
    }

    #[tokio::test]
    async fn apply_patch_tool_writes_and_creates_files() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        std::fs::write(temp.path().join("src.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let registry = ToolRegistry::builtin();
        let patch_tool = registry.get("apply_patch").unwrap();
        let diff = "--- a/src.rs\n+++ b/src.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-fn b() {}\n+fn beta() {}\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+created\n";
        patch_tool
            .execute(json!({"diff":diff}), &context)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join("src.rs")).unwrap(),
            "fn a() {}\nfn beta() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("new.txt")).unwrap(),
            "created\n"
        );
    }

    #[tokio::test]
    async fn plan_tools_persist_and_complete_tasks() {
        let temp = tempfile::tempdir().unwrap();
        let context = context(&temp);
        let registry = ToolRegistry::builtin();
        let update = registry.get("update_plan").unwrap();
        update
            .execute(
                json!({
                    "goal":"finish the upgrade",
                    "tasks":[
                        {"title":"inspect","acceptance":["read files"]},
                        {"title":"implement","acceptance":["tests pass"]}
                    ]
                }),
                &context,
            )
            .await
            .unwrap();
        let plan = context.plan.current().unwrap();
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(plan.tasks[0].id, "task-1");
        let task_update = registry.get("task_update").unwrap();
        task_update
            .execute(
                json!({"task_id":"task-1","status":"completed","note":"read"}),
                &context,
            )
            .await
            .unwrap();
        task_update
            .execute(json!({"task_id":"task-2","status":"completed"}), &context)
            .await
            .unwrap();
        let plan = context.plan.current().unwrap();
        assert_eq!(plan.status, tv_core::models::PlanStatus::Completed);
        assert!(context.memory.get_plan(&plan.id).unwrap().is_some());
    }

    #[tokio::test]
    async fn invalid_arguments_are_rejected_before_execution() {
        let registry = ToolRegistry::builtin();
        let read = registry.get("read_file").unwrap();
        let errors = crate::validate::validate(
            &read.definition().parameters,
            &json!({"path": 42, "extra": true}),
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| error.contains("extra")));
        assert!(errors
            .iter()
            .any(|error| error.contains("expected type string")));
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
