use serde::{Deserialize, Serialize};
use serde_json::Value;

use tv_core::config::ExternalCommand;
use tv_core::TvResult;

use crate::command::{CommandRunner, IntegrationStatus};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultaCommand {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub explanation: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub technologies: Vec<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub risk: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub usage_count: i64,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultaHit {
    pub command: VaultaCommand,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultaSearch {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub hits: Vec<VaultaHit>,
    #[serde(default)]
    pub took_ms: u64,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Clone)]
pub struct VaultaAdapter {
    runner: CommandRunner,
    enabled: bool,
}

impl VaultaAdapter {
    pub fn new(config: &ExternalCommand) -> Self {
        Self {
            runner: CommandRunner::new(config.command.clone(), config.timeout_seconds),
            enabled: config.enabled,
        }
    }

    pub fn status(&self) -> IntegrationStatus {
        let available = self.enabled && self.runner.available();
        IntegrationStatus {
            name: "vaulta".into(),
            enabled: self.enabled,
            available,
            command: self.runner.program.clone(),
            detail: if !self.enabled {
                "disabled in configuration".into()
            } else if available {
                "read-only command knowledge search and inspection".into()
            } else {
                "vaulta binary not found on PATH".into()
            },
        }
    }

    pub async fn capabilities(&self) -> TvResult<Value> {
        self.runner
            .run_json(&["--json".into(), "capabilities".into()])
            .await
    }

    /// One compact context bundle for an agent: workflow, commands, templates,
    /// hazards and next retrieval steps. Read-only and token-budgeted by Vaulta.
    pub async fn advise(
        &self,
        task: &str,
        project: Option<&str>,
        technology: Option<&str>,
        budget: usize,
        limit: usize,
    ) -> TvResult<Value> {
        let mut args = vec![
            "--json".into(),
            "advise".into(),
            task.to_string(),
            "--budget".into(),
            budget.clamp(200, 8_000).to_string(),
            "--limit".into(),
            limit.clamp(1, 20).to_string(),
        ];
        if let Some(project) = project {
            args.push("--project".into());
            args.push(project.to_string());
        }
        if let Some(technology) = technology {
            args.push("--tech".into());
            args.push(technology.to_string());
        }
        let value = self.runner.run_json(&args).await?;
        require_advice_schema(&value)?;
        Ok(value)
    }

    pub async fn search(
        &self,
        query: &str,
        project: Option<&str>,
        limit: usize,
    ) -> TvResult<VaultaSearch> {
        let mut args = vec![
            "--json".into(),
            "search".into(),
            query.to_string(),
            "--limit".into(),
            limit.clamp(1, 100).to_string(),
        ];
        if let Some(project) = project {
            args.push("--project".into());
            args.push(project.to_string());
        }
        let value = self.runner.run_json(&args).await?;
        parse_search(&value)
    }

    pub async fn show(&self, id: &str) -> TvResult<VaultaCommand> {
        let value = self
            .runner
            .run_json(&["--json".into(), "show".into(), id.to_string()])
            .await?;
        parse_command(&value)
    }

    pub async fn list(&self, limit: usize) -> TvResult<Vec<VaultaCommand>> {
        let value = self
            .runner
            .run_json(&[
                "--json".into(),
                "list".into(),
                "--limit".into(),
                limit.clamp(1, 500).to_string(),
            ])
            .await?;
        Ok(value
            .get("commands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|value| parse_command(value).ok())
            .collect())
    }
}

fn require_advice_schema(value: &Value) -> TvResult<()> {
    let schema = value
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if schema != "vaulta.advise/v1" {
        return Err(tv_core::TvError::Integration(format!(
            "Vaulta returned schema `{schema}`; expected vaulta.advise/v1 (upgrade Vaulta)"
        )));
    }
    Ok(())
}

pub fn parse_search(value: &Value) -> TvResult<VaultaSearch> {
    serde_json::from_value(value.clone()).map_err(|error| {
        tv_core::TvError::Integration(format!("unexpected Vaulta search response: {error}"))
    })
}

pub fn parse_command(value: &Value) -> TvResult<VaultaCommand> {
    serde_json::from_value(value.clone()).map_err(|error| {
        tv_core::TvError::Integration(format!("unexpected Vaulta command response: {error}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn advise_schema_is_required() {
        assert!(require_advice_schema(&json!({"schema":"vaulta.advise/v1"})).is_ok());
        assert!(require_advice_schema(&json!({"schema":"vaulta.search/v1"})).is_err());
        assert!(require_advice_schema(&json!({})).is_err());
    }

    #[test]
    fn parses_search_response_contract() {
        let value = json!({
            "query": "rebuild docker",
            "hits": [{
                "command": {
                    "id": "abc", "name": "Rebuild", "command": "docker compose up -d --build",
                    "description": "rebuild services", "tags": ["docker"], "technologies": ["Docker"],
                    "projects": ["demo"], "risk": "normal", "favorite": false, "usage_count": 2
                },
                "score": 0.92,
                "reasons": ["fts"],
                "snippet": "docker compose"
            }],
            "took_ms": 3,
            "engine": "hybrid",
            "notes": []
        });
        let search = parse_search(&value).unwrap();
        assert_eq!(search.hits.len(), 1);
        assert_eq!(
            search.hits[0].command.command,
            "docker compose up -d --build"
        );
        assert_eq!(search.engine, "hybrid");
    }
}
