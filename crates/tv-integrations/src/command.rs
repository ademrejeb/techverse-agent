use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command;
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone)]
pub struct CommandRunner {
    pub program: String,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandRunner {
    pub fn new(program: impl Into<String>, timeout_seconds: u64) -> Self {
        Self {
            program: program.into(),
            timeout: Duration::from_secs(timeout_seconds.max(1)),
        }
    }

    pub fn available(&self) -> bool {
        let path = Path::new(&self.program);
        if path.components().count() > 1 {
            return path.is_file();
        }
        which::which(&self.program).is_ok()
    }

    pub async fn run(&self, args: &[String]) -> TvResult<CommandOutput> {
        self.run_in(args, None).await
    }

    pub async fn run_in(&self, args: &[String], cwd: Option<&Path>) -> TvResult<CommandOutput> {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let child = command.spawn().map_err(|error| {
            TvError::Integration(format!("could not start `{}`: {error}", self.program))
        })?;
        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                TvError::Integration(format!(
                    "`{}` timed out after {}s",
                    self.program,
                    self.timeout.as_secs()
                ))
            })?
            .map_err(|error| TvError::Integration(format!("`{}` failed: {error}", self.program)))?;
        Ok(CommandOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        })
    }

    pub async fn run_json(&self, args: &[String]) -> TvResult<Value> {
        self.run_json_in(args, None).await
    }

    pub async fn run_json_in(&self, args: &[String], cwd: Option<&Path>) -> TvResult<Value> {
        let output = self.run_in(args, cwd).await?;
        if !output.success {
            return Err(TvError::Integration(format!(
                "`{}` exited with {:?}: {}",
                self.program,
                output.code,
                tv_core::util::truncate_chars(output.stderr.trim(), 800)
            )));
        }
        serde_json::from_str(&output.stdout).map_err(|error| {
            TvError::Integration(format!(
                "`{}` returned invalid JSON: {error}; output: {}",
                self.program,
                tv_core::util::truncate_chars(&output.stdout, 500)
            ))
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IntegrationStatus {
    pub name: String,
    pub enabled: bool,
    pub available: bool,
    pub command: String,
    pub detail: String,
}
