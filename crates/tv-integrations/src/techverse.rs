use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use tv_core::config::ExternalCommand;
use tv_core::{TvError, TvResult};

use crate::command::{CommandRunner, IntegrationStatus};

/// Adapter for the proprietary TechVerse Rust analysis engine (`tech-debt`).
/// The engine is deliberately consumed as an external, optional binary: its
/// license is proprietary, so this open-source harness neither copies nor
/// re-licenses its source. The process/JSON contract is the integration seam.
#[derive(Clone)]
pub struct TechverseEngineAdapter {
    runner: CommandRunner,
    enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineIssue {
    pub rule_id: String,
    pub rule_name: String,
    pub severity: String,
    pub category: String,
    pub message: String,
    #[serde(default)]
    pub suggestion: Option<String>,
    pub file_path: String,
    pub line_number: u32,
    #[serde(default)]
    pub column: u32,
    #[serde(default)]
    pub code_snippet: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineReport {
    pub path: String,
    #[serde(default)]
    pub files_scanned: u32,
    #[serde(default)]
    pub files_analyzed: u32,
    #[serde(default)]
    pub lines_analyzed: u64,
    #[serde(default)]
    pub issues: Vec<EngineIssue>,
    #[serde(default)]
    pub total_complexity: f64,
    #[serde(default)]
    pub duration_ms: u64,
}

impl TechverseEngineAdapter {
    pub fn new(config: &ExternalCommand) -> Self {
        Self {
            runner: CommandRunner::new(config.command.clone(), config.timeout_seconds),
            enabled: config.enabled,
        }
    }

    pub fn status(&self) -> IntegrationStatus {
        let available = self.enabled && self.runner.available();
        IntegrationStatus {
            name: "techverse-engine".into(),
            enabled: self.enabled,
            available,
            command: self.runner.program.clone(),
            detail: if !self.enabled {
                "disabled; proprietary engine is optional and not bundled".into()
            } else if available {
                "external tech-debt analysis binary; JSON contract".into()
            } else {
                "tech-debt binary not found; set integrations.techverse_engine.command".into()
            },
        }
    }

    pub async fn analyze(&self, path: &Path) -> TvResult<EngineReport> {
        let value = self
            .runner
            .run_json(&[
                "analyze".into(),
                path.display().to_string(),
                "--format".into(),
                "json".into(),
            ])
            .await?;
        parse_report(&value)
    }

    pub fn license_note(&self) -> &'static str {
        "The TechVerse `tech-debt` engine is proprietary. This adapter only invokes an installed binary through its JSON output and never vendors its code."
    }
}

pub fn parse_report(value: &Value) -> TvResult<EngineReport> {
    serde_json::from_value(value.clone())
        .map_err(|error| TvError::Integration(format!("unexpected tech-debt response: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_engine_directory_analysis() {
        let value = json!({
            "path": "src",
            "files_scanned": 4,
            "files_analyzed": 4,
            "lines_analyzed": 120,
            "issues": [{
                "rule_id": "TD001",
                "rule_name": "Complexity",
                "severity": "high",
                "category": "Complexity",
                "message": "function too complex",
                "file_path": "src/a.rs",
                "line_number": 10,
                "column": 1
            }],
            "issues_by_language": {"rust": 1},
            "issues_by_rule": {"TD001": 1},
            "total_complexity": 12.5,
            "duration_ms": 8
        });
        let report = parse_report(&value).unwrap();
        assert_eq!(report.issues[0].rule_id, "TD001");
        assert_eq!(report.files_analyzed, 4);
    }
}
