//! Lifecycle hooks configured as shell commands.
//!
//! Hooks receive a filtered environment (no inherited secrets) plus
//! `TV_EVENT`, `TV_RUN_ID`, `TV_SESSION_ID`, `TV_WORKSPACE` and optionally
//! `TV_TOOL_NAME`. A hook configured with `failure = "block"` can veto a
//! mutating action; hook failure never silently disables approvals or policy.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;
use tv_core::config::{HookConfig, HookFailure, HooksConfig};
use tv_core::TvResult;

use crate::sandbox::SandboxPolicy;

#[derive(Debug, Clone, Default)]
pub struct HookOutcome {
    pub blocked: bool,
    pub warnings: Vec<String>,
    pub outputs: Vec<String>,
}

pub struct HookRunner {
    hooks: Vec<HookConfig>,
    workspace: PathBuf,
    run_id: String,
    session_id: String,
    sandbox: SandboxPolicy,
}

impl HookRunner {
    pub fn new(
        config: &HooksConfig,
        workspace: PathBuf,
        run_id: impl Into<String>,
        session_id: impl Into<String>,
        sandbox: SandboxPolicy,
    ) -> Self {
        Self {
            hooks: if config.enabled {
                config
                    .hooks
                    .iter()
                    .filter(|hook| hook.enabled)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
            workspace,
            run_id: run_id.into(),
            session_id: session_id.into(),
            sandbox,
        }
    }

    pub fn has(&self, event: &str) -> bool {
        self.hooks.iter().any(|hook| hook.event == event)
    }

    pub async fn run(&self, event: &str, tool: Option<&str>) -> TvResult<HookOutcome> {
        let mut outcome = HookOutcome::default();
        for hook in self.hooks.iter().filter(|hook| hook.event == event) {
            let mut command = shell_command(&hook.command);
            command
                .current_dir(&self.workspace)
                .env_clear()
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            for name in [
                "PATH",
                "HOME",
                "USERPROFILE",
                "TEMP",
                "TMP",
                "TMPDIR",
                "SYSTEMROOT",
                "COMSPEC",
                "PATHEXT",
                "SHELL",
                "LANG",
            ] {
                if let Ok(value) = std::env::var(name) {
                    command.env(name, value);
                }
            }
            command
                .env("TV_EVENT", event)
                .env("TV_RUN_ID", &self.run_id)
                .env("TV_SESSION_ID", &self.session_id)
                .env("TV_WORKSPACE", &self.workspace)
                .env("TV_PERMISSION", format!("{:?}", self.sandbox.mode));
            if let Some(tool) = tool {
                command.env("TV_TOOL_NAME", tool);
            }
            let wait = Duration::from_secs(hook.timeout_seconds.clamp(1, 600));
            let result = tokio::time::timeout(wait, command.output()).await;
            match result {
                Ok(Ok(output)) => {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let text =
                        tv_core::util::truncate_chars(&tv_core::events::redact(&text), 8_000);
                    if output.status.success() {
                        if !text.trim().is_empty() {
                            outcome.outputs.push(format!("{event}: {}", text.trim()));
                        }
                    } else {
                        let message = format!(
                            "hook `{event}` exited with {:?}: {}",
                            output.status.code(),
                            text.trim()
                        );
                        match hook.failure {
                            HookFailure::Block => {
                                outcome.blocked = true;
                                outcome.warnings.push(message.clone());
                                outcome.outputs.push(message);
                            }
                            HookFailure::Warn => {
                                outcome.warnings.push(message.clone());
                                outcome.outputs.push(message);
                            }
                            HookFailure::Ignore => {}
                        }
                    }
                }
                Ok(Err(error)) => {
                    let message = format!("hook `{event}` could not start: {error}");
                    if hook.failure == HookFailure::Block {
                        outcome.blocked = true;
                    }
                    if hook.failure != HookFailure::Ignore {
                        outcome.warnings.push(message.clone());
                        outcome.outputs.push(message);
                    }
                }
                Err(_) => {
                    let message =
                        format!("hook `{event}` timed out after {}s", hook.timeout_seconds);
                    if hook.failure == HookFailure::Block {
                        outcome.blocked = true;
                    }
                    if hook.failure != HookFailure::Ignore {
                        outcome.warnings.push(message.clone());
                        outcome.outputs.push(message);
                    }
                }
            }
        }
        Ok(outcome)
    }
}

pub fn shell_command(command_line: &str) -> Command {
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd");
        command.args(["/C", command_line]);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("sh");
        command.args(["-c", command_line]);
        command
    }
}

/// Do not let a hook escape into an unrelated directory.
pub fn ensure_inside(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

/// Environment passed to hooks, exposed for documentation and tests.
pub fn hook_environment(
    event: &str,
    run_id: &str,
    session_id: &str,
    workspace: &Path,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("TV_EVENT".into(), event.into());
    env.insert("TV_RUN_ID".into(), run_id.into());
    env.insert("TV_SESSION_ID".into(), session_id.into());
    env.insert("TV_WORKSPACE".into(), workspace.display().to_string());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(hooks: Vec<HookConfig>) -> HookRunner {
        HookRunner::new(
            &HooksConfig {
                enabled: true,
                hooks,
            },
            std::env::temp_dir(),
            "run",
            "session",
            SandboxPolicy {
                mode: tv_core::models::SandboxMode::Off,
                memory_mb: 512,
                cpu_seconds: 10,
                max_processes: 8,
                allow_network: false,
                require_network_isolation: false,
                docker_image: None,
                appcontainer_read_roots: Vec::new(),
            },
        )
    }

    fn hook(event: &str, command: &str, failure: HookFailure) -> HookConfig {
        HookConfig {
            event: event.into(),
            command: command.into(),
            timeout_seconds: 10,
            failure,
            enabled: true,
        }
    }

    #[tokio::test]
    async fn successful_hook_reports_output() {
        #[cfg(windows)]
        let command = "echo hook-ok";
        #[cfg(not(windows))]
        let command = "echo hook-ok";
        let runner = runner(vec![hook("session-start", command, HookFailure::Warn)]);
        let outcome = runner.run("session-start", None).await.unwrap();
        assert!(!outcome.blocked);
        assert!(outcome.outputs.join("\n").contains("hook-ok"));
    }

    #[tokio::test]
    async fn blocking_hook_vetoes_the_action() {
        #[cfg(windows)]
        let command = "exit /b 3";
        #[cfg(not(windows))]
        let command = "exit 3";
        let runner = runner(vec![hook("before-tool", command, HookFailure::Block)]);
        let outcome = runner.run("before-tool", Some("write_file")).await.unwrap();
        assert!(outcome.blocked);
        assert!(!outcome.warnings.is_empty());
    }

    #[tokio::test]
    async fn ignored_hook_failure_does_not_block() {
        #[cfg(windows)]
        let command = "exit /b 3";
        #[cfg(not(windows))]
        let command = "exit 3";
        let runner = runner(vec![hook("before-tool", command, HookFailure::Ignore)]);
        let outcome = runner.run("before-tool", None).await.unwrap();
        assert!(!outcome.blocked);
        assert!(outcome.warnings.is_empty());
    }
}
