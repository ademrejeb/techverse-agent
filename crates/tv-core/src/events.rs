use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    RunStarted {
        run_id: String,
        task: String,
        mode: String,
        workspace: String,
    },
    State {
        state: String,
    },
    ModelSelected {
        provider: String,
        model: String,
        reason: String,
    },
    ContextBuilt {
        used_tokens: u32,
        budget_tokens: u32,
        dropped_messages: usize,
    },
    ModelResponse {
        input_tokens: u32,
        output_tokens: u32,
        finish_reason: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        output: String,
    },
    Verification {
        command: String,
        success: bool,
        exit_code: Option<i32>,
    },
    Error {
        message: String,
    },
    Hook {
        event: String,
        success: bool,
        blocked: bool,
        output: String,
    },
    RunFinished {
        status: String,
        answer: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub timestamp: DateTime<Utc>,
    #[serde(flatten)]
    pub event: RunEvent,
}

pub fn redact(text: &str) -> String {
    let patterns = [
        (
            r#"(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*['"]?[A-Za-z0-9_\-]{8,}"#,
            "$1=<redacted>",
        ),
        (r#"sk-[A-Za-z0-9_\-]{16,}"#, "sk-<redacted>"),
        (r#"ghp_[A-Za-z0-9]{20,}"#, "ghp_<redacted>"),
    ];
    let mut output = text.to_string();
    for (pattern, replacement) in patterns {
        if let Ok(regex) = regex::Regex::new(pattern) {
            output = regex.replace_all(&output, replacement).into_owned();
        }
    }
    output
}
