use serde_json::Value;

use tv_core::config::ExternalCommand;
use tv_core::TvResult;

use crate::command::{CommandRunner, IntegrationStatus};

#[derive(Clone)]
pub struct TricsAdapter {
    runner: CommandRunner,
    enabled: bool,
}

impl TricsAdapter {
    pub fn new(config: &ExternalCommand) -> Self {
        Self {
            runner: CommandRunner::new(config.command.clone(), config.timeout_seconds),
            enabled: config.enabled,
        }
    }

    pub fn status(&self) -> IntegrationStatus {
        let available = self.enabled && self.runner.available();
        IntegrationStatus {
            name: "trics".into(),
            enabled: self.enabled,
            available,
            command: self.runner.program.clone(),
            detail: if !self.enabled {
                "disabled in configuration".into()
            } else if available {
                "read-only Atlas/Lens/Guard intelligence".into()
            } else {
                "trics binary not found on PATH".into()
            },
        }
    }

    pub async fn capabilities(&self) -> TvResult<Value> {
        self.runner
            .run_json(&["--format".into(), "json".into(), "capabilities".into()])
            .await
    }

    pub async fn status_json(&self, workspace: Option<&std::path::Path>) -> TvResult<Value> {
        self.run_json_in(workspace, &strs(&["--format", "json", "status"]))
            .await
    }

    pub async fn editor(&self, workspace: Option<&std::path::Path>) -> TvResult<Value> {
        self.run_json_in(workspace, &strs(&["--format", "json", "editor"]))
            .await
    }

    /// One compact, token-budgeted repository briefing: relevant files and
    /// symbols, impact, hotspots, findings, architecture and next queries.
    pub async fn brief(
        &self,
        workspace: Option<&std::path::Path>,
        task: &str,
        budget: usize,
        files: usize,
    ) -> TvResult<Value> {
        let args = vec![
            "--format".into(),
            "json".into(),
            "brief".into(),
            task.to_string(),
            "--budget".into(),
            budget.clamp(200, 8_000).to_string(),
            "--files".into(),
            files.clamp(1, 30).to_string(),
        ];
        let value = self.run_json_in(workspace, &args).await?;
        require_brief_schema(&value)?;
        Ok(value)
    }

    pub async fn atlas_search(
        &self,
        workspace: Option<&std::path::Path>,
        query: &str,
    ) -> TvResult<Value> {
        self.run_json_in(
            workspace,
            &strs(&["--format", "json", "atlas", "search", query]),
        )
        .await
    }

    pub async fn impact(
        &self,
        workspace: Option<&std::path::Path>,
        file: Option<&str>,
    ) -> TvResult<Value> {
        let mut args = vec![
            "--format".into(),
            "json".into(),
            "atlas".into(),
            "impact".into(),
        ];
        if let Some(file) = file {
            args.push("--file".into());
            args.push(file.to_string());
        }
        self.run_json_in(workspace, &args).await
    }

    async fn run_json_in(
        &self,
        workspace: Option<&std::path::Path>,
        owned: &[String],
    ) -> TvResult<Value> {
        self.runner.run_json_in(owned, workspace).await
    }
}

fn require_brief_schema(value: &Value) -> TvResult<()> {
    let schema = value
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if schema != "trics.brief/v1" {
        return Err(tv_core::TvError::Integration(format!(
            "TRICS returned schema `{schema}`; expected trics.brief/v1 (upgrade TRICS)"
        )));
    }
    Ok(())
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

pub fn summarize_status(value: &Value) -> String {
    let project = value
        .get("project")
        .and_then(|project| project.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let files = value.get("files").and_then(Value::as_u64).unwrap_or(0);
    let findings = value
        .pointer("/findings/open")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let containers = value
        .pointer("/docker/containers")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    format!(
        "TRICS project {project}: {files} files, {findings} open findings, {containers} containers"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn brief_schema_is_required() {
        assert!(require_brief_schema(&json!({"schema":"trics.brief/v1"})).is_ok());
        assert!(require_brief_schema(&json!({"schema":"trics.status/v1"})).is_err());
    }

    #[test]
    fn status_summary_reports_counts() {
        let value = json!({
            "project": {"name": "demo"},
            "files": 12,
            "findings": {"open": 3},
            "docker": {"containers": 2}
        });
        assert_eq!(
            summarize_status(&value),
            "TRICS project demo: 12 files, 3 open findings, 2 containers"
        );
    }
}
