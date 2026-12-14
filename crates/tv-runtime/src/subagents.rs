//! Subagent orchestration.
//!
//! A subagent is a real [`AgentRuntime`] run with its own profile, model role,
//! tool allowlist and budget. Read-only roles share the parent workspace.
//! Write-enabled roles run in a detached Git worktree by default; their
//! changes are returned as a unified patch so the parent can review and apply
//! them deliberately. This prevents two agents from corrupting the same files.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tv_core::config::Config;
use tv_core::models::{AgentMode, AgentRole, PermissionLevel};
use tv_core::{Paths, TvError, TvResult};
use uuid::Uuid;

use crate::agent::{AgentRuntime, RunOptions, RuntimeOptions};
use crate::approval::Approver;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentRequest {
    pub role: AgentRole,
    pub task: String,
    #[serde(default)]
    pub profile: Option<String>,
    /// Use a Git worktree. Defaults to true for write-capable roles.
    #[serde(default)]
    pub isolate: Option<bool>,
    #[serde(default)]
    pub max_iterations: Option<u32>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentResult {
    pub role: AgentRole,
    pub profile: String,
    pub status: String,
    pub answer: String,
    pub run_id: String,
    pub session_id: String,
    pub model: String,
    pub workspace: String,
    pub isolated: bool,
    pub worktree: Option<String>,
    /// Unified diff produced by an isolated write agent.
    pub patch: Option<String>,
    pub error: Option<String>,
}

pub struct SubagentFactory {
    config: Config,
    paths: Paths,
    workspace: PathBuf,
    approver: Arc<dyn Approver>,
}

impl SubagentFactory {
    pub fn new(
        config: Config,
        paths: Paths,
        workspace: PathBuf,
        approver: Arc<dyn Approver>,
    ) -> Self {
        Self {
            config,
            paths,
            workspace,
            approver,
        }
    }

    /// Run one subagent. The role profile decides read-only versus write access.
    pub async fn run(&self, request: SubagentRequest) -> TvResult<SubagentResult> {
        let profile_name = request
            .profile
            .clone()
            .unwrap_or_else(|| request.role.profile().to_string());
        let profile = self
            .config
            .profile(Some(&profile_name))
            .cloned()
            .map_err(|error| {
                TvError::Config(format!(
                    "subagent role {} needs profile `{profile_name}`: {error}",
                    request.role.label()
                ))
            })?;
        let read_only = matches!(
            profile.mode,
            AgentMode::Plan | AgentMode::Review | AgentMode::Research
        ) || profile.verification_required == Some(false)
            && profile.mode == AgentMode::Plan;
        let isolate = request.isolate.unwrap_or(!read_only);

        let mut workspace = self.workspace.clone();
        let mut worktree = None;
        if isolate {
            let path = self.create_worktree()?;
            workspace = path.clone();
            worktree = Some(path.display().to_string());
        }

        let mut config = self.config.clone();
        // Subagents must not recursively delegate.
        config.execution.max_delegations = 0;
        if read_only {
            config.security.permission = PermissionLevel::ReadOnly;
            config.execution.approval = tv_core::config::ApprovalMode::Deny;
        }
        let runtime = AgentRuntime::new(RuntimeOptions {
            config,
            paths: self.paths.clone(),
            workspace: workspace.clone(),
            profile: profile_name.clone(),
            approver: self.approver.clone(),
        })
        .await?;
        let mut options = RunOptions::new(request.task.clone());
        options.max_iterations = request.max_iterations;
        options.model = request
            .model
            .clone()
            .or_else(|| self.config.role_model(request.role).map(str::to_string));
        if read_only {
            options.mode = Some(AgentMode::Plan);
        }
        let report = runtime.run(options).await;
        let patch = if worktree.is_some() {
            self.collect_patch(&workspace).ok()
        } else {
            None
        };
        if let Some(path) = &worktree {
            let _ = self.remove_worktree(Path::new(path));
        }
        let report = report?;
        Ok(SubagentResult {
            role: request.role,
            profile: profile_name,
            status: report.status.clone(),
            answer: report.answer,
            run_id: report.run_id,
            session_id: report.session_id,
            model: report.model,
            workspace: workspace.display().to_string(),
            isolated: worktree.is_some(),
            worktree,
            patch,
            error: report.error,
        })
    }

    /// Run independent subagents with bounded concurrency.
    pub async fn run_parallel(
        &self,
        requests: Vec<SubagentRequest>,
        concurrency: usize,
    ) -> Vec<TvResult<SubagentResult>> {
        let limit = concurrency.clamp(1, 8);
        let mut pending = requests.into_iter().enumerate().collect::<Vec<_>>();
        let mut results: Vec<Option<TvResult<SubagentResult>>> =
            (0..pending.len()).map(|_| None).collect();
        while !pending.is_empty() {
            let batch: Vec<_> = pending.drain(..limit.min(pending.len())).collect();
            let mut tasks = Vec::new();
            for (index, request) in batch {
                let factory = SubagentFactory {
                    config: self.config.clone(),
                    paths: self.paths.clone(),
                    workspace: self.workspace.clone(),
                    approver: self.approver.clone(),
                };
                tasks.push((
                    index,
                    tokio::spawn(async move { factory.run(request).await }),
                ));
            }
            for (index, task) in tasks {
                let result = match task.await {
                    Ok(result) => result,
                    Err(error) => Err(TvError::Tool(format!("subagent task failed: {error}"))),
                };
                results[index] = Some(result);
            }
        }
        results
            .into_iter()
            .map(|result| {
                result.unwrap_or_else(|| Err(TvError::Tool("subagent slot missing".into())))
            })
            .collect()
    }

    fn create_worktree(&self) -> TvResult<PathBuf> {
        if !is_git_repo(&self.workspace) {
            return Err(TvError::Tool(
                "isolation requires a Git repository; run with isolate=false only if you accept shared writes"
                    .into(),
            ));
        }
        let base = self.workspace.join(".tv").join("worktrees");
        std::fs::create_dir_all(&base)?;
        let path = base.join(format!("subagent-{}", Uuid::new_v4().simple()));
        let output = Command::new("git")
            .args([
                "worktree",
                "add",
                "--detach",
                &path.to_string_lossy(),
                "HEAD",
            ])
            .current_dir(&self.workspace)
            .output()
            .map_err(|error| TvError::Tool(format!("git worktree unavailable: {error}")))?;
        if !output.status.success() {
            return Err(TvError::Tool(format!(
                "git worktree add failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(path)
    }

    fn collect_patch(&self, worktree: &Path) -> TvResult<String> {
        let add = Command::new("git")
            .args(["add", "-A"])
            .current_dir(worktree)
            .output()
            .map_err(|error| TvError::Tool(format!("git add failed: {error}")))?;
        if !add.status.success() {
            return Err(TvError::Tool(format!(
                "git add in worktree failed: {}",
                String::from_utf8_lossy(&add.stderr)
            )));
        }
        let diff = Command::new("git")
            .args(["diff", "--cached", "--binary"])
            .current_dir(worktree)
            .output()
            .map_err(|error| TvError::Tool(format!("git diff failed: {error}")))?;
        if !diff.status.success() {
            return Err(TvError::Tool(format!(
                "git diff in worktree failed: {}",
                String::from_utf8_lossy(&diff.stderr)
            )));
        }
        Ok(tv_core::util::truncate_chars(
            &String::from_utf8_lossy(&diff.stdout),
            200_000,
        ))
    }

    fn remove_worktree(&self, path: &Path) -> TvResult<()> {
        let output = Command::new("git")
            .args(["worktree", "remove", "--force", &path.to_string_lossy()])
            .current_dir(&self.workspace)
            .output()
            .map_err(|error| TvError::Tool(format!("git worktree unavailable: {error}")))?;
        if !output.status.success() {
            return Err(TvError::Tool(format!(
                "git worktree remove failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(())
    }
}

fn is_git_repo(workspace: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(workspace)
        .output()
        .map(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_profiles_do_not_require_isolation() {
        let profile = Config::default().profile(Some("reviewer")).unwrap().clone();
        assert!(matches!(profile.mode, AgentMode::Review));
    }
}
