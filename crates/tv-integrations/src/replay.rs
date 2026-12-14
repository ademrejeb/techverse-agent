use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tv_core::config::ReplayConfig;
use tv_core::events::EventEnvelope;
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestResult {
    pub recording_id: String,
    pub accepted: usize,
    pub duplicates: usize,
    #[serde(default)]
    pub rejected: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayRecording {
    pub id: String,
    pub name: String,
    pub application: String,
    pub status: String,
    #[serde(rename = "eventCount", default)]
    pub event_count: i64,
    #[serde(rename = "errorCount", default)]
    pub error_count: i64,
    #[serde(rename = "startedAt", default)]
    pub started_at: String,
}

#[derive(Clone)]
pub struct ReplayAdapter {
    base_url: String,
    token: Option<String>,
    application: String,
    enabled: bool,
    client: reqwest::Client,
}

impl ReplayAdapter {
    pub fn new(config: &ReplayConfig) -> Self {
        let token = config
            .token_env
            .as_ref()
            .and_then(|name| std::env::var(name).ok())
            .filter(|value| !value.trim().is_empty());
        Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            token,
            application: config.application.clone(),
            enabled: config.enabled,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn application(&self) -> &str {
        &self.application
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{}", self.base_url, path);
        let mut request = self.client.request(method, url);
        if let Some(token) = &self.token {
            request = request.header("x-replay-token", token);
        }
        request
    }

    pub async fn health(&self) -> TvResult<Value> {
        let response = self
            .request(reqwest::Method::GET, "/api/v1/health")
            .send()
            .await
            .map_err(|error| {
                TvError::Integration(format!("Replay collector unavailable: {error}"))
            })?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Integration(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Integration(format!(
                "Replay health returned HTTP {}: {}",
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 400)
            )));
        }
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn record(
        &self,
        run_id: &str,
        name: &str,
        events: &[ReplayEvent],
    ) -> TvResult<IngestResult> {
        if !self.enabled {
            return Err(TvError::Integration("Replay recording is disabled".into()));
        }
        if events.is_empty() {
            return Ok(IngestResult {
                recording_id: run_id.into(),
                accepted: 0,
                duplicates: 0,
                rejected: vec![],
            });
        }
        let mut accepted = 0usize;
        let mut duplicates = 0usize;
        let mut rejected = Vec::new();
        let mut recording_id = run_id.to_string();
        for chunk in events.chunks(500) {
            let batch = json!({
                "application": self.application,
                "environment": "local",
                "sessionId": run_id,
                "name": name,
                "events": chunk,
            });
            let response = self
                .request(reqwest::Method::POST, "/api/v1/ingest")
                .json(&batch)
                .send()
                .await
                .map_err(|error| TvError::Integration(format!("Replay ingest failed: {error}")))?;
            let status = response.status();
            let text = response
                .text()
                .await
                .map_err(|error| TvError::Integration(error.to_string()))?;
            if !status.is_success() {
                return Err(TvError::Integration(format!(
                    "Replay ingest returned HTTP {}: {}",
                    status.as_u16(),
                    tv_core::util::truncate_chars(&text, 500)
                )));
            }
            let result: IngestResult = serde_json::from_str(&text).map_err(|error| {
                TvError::Integration(format!("unexpected Replay ingest response: {error}"))
            })?;
            recording_id = result.recording_id;
            accepted += result.accepted;
            duplicates += result.duplicates;
            rejected.extend(result.rejected);
        }
        Ok(IngestResult {
            recording_id,
            accepted,
            duplicates,
            rejected,
        })
    }

    pub async fn list_recordings(&self, limit: usize) -> TvResult<Vec<ReplayRecording>> {
        let response = self
            .request(
                reqwest::Method::GET,
                &format!("/api/v1/recordings?limit={}", limit.clamp(1, 500)),
            )
            .send()
            .await
            .map_err(|error| TvError::Integration(format!("Replay list failed: {error}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Integration(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Integration(format!(
                "Replay list returned HTTP {}: {}",
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 400)
            )));
        }
        let value: Value = serde_json::from_str(&text)?;
        Ok(
            serde_json::from_value(value.get("items").cloned().unwrap_or(Value::Array(vec![])))
                .unwrap_or_default(),
        )
    }

    /// One compact incident digest for an agent: first error, grouped failure
    /// signatures, slow spans, trace shape and evidence limits.
    pub async fn digest(&self, id: &str, budget: usize) -> TvResult<Value> {
        if id.is_empty()
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(TvError::Integration("invalid Replay recording id".into()));
        }
        let response = self
            .request(
                reqwest::Method::GET,
                &format!(
                    "/api/v1/recordings/{id}/digest?budget={}",
                    budget.clamp(200, 8_000)
                ),
            )
            .send()
            .await
            .map_err(|error| TvError::Integration(format!("Replay digest failed: {error}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Integration(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Integration(format!(
                "Replay digest returned HTTP {}: {}",
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 500)
            )));
        }
        let value: Value = serde_json::from_str(&text)?;
        let schema = value
            .get("schema")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if schema != "replay.digest/v1" {
            return Err(TvError::Integration(format!(
                "Replay returned schema `{schema}`; expected replay.digest/v1 (upgrade Replay)"
            )));
        }
        Ok(value)
    }

    pub async fn latest_digest(&self, budget: usize) -> TvResult<Value> {
        let mut recordings = self.list_recordings(1).await?;
        let recording = recordings
            .pop()
            .ok_or_else(|| TvError::NotFound("no Replay recordings yet".into()))?;
        self.digest(&recording.id, budget).await
    }

    pub async fn get_recording(&self, id: &str) -> TvResult<Value> {
        let response = self
            .request(reqwest::Method::GET, &format!("/api/v1/recordings/{id}"))
            .send()
            .await
            .map_err(|error| TvError::Integration(format!("Replay get failed: {error}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Integration(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Integration(format!(
                "Replay get returned HTTP {}: {}",
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 400)
            )));
        }
        Ok(serde_json::from_str(&text)?)
    }
}

pub fn events_from_envelopes(envelopes: &[EventEnvelope]) -> Vec<ReplayEvent> {
    envelopes
        .iter()
        .map(|envelope| {
            let mut value = serde_json::to_value(&envelope.event).unwrap_or(Value::Null);
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("event")
                .to_string();
            if let Some(object) = value.as_object_mut() {
                object.remove("type");
            }
            ReplayEvent {
                kind: format!("tv.{kind}"),
                timestamp: Some(envelope.timestamp.to_rfc3339()),
                severity: if kind == "error" {
                    Some("error".into())
                } else {
                    Some("info".into())
                },
                source: Some("techverse-agent".into()),
                payload: json!({ "seq": envelope.seq, "event": value }),
            }
        })
        .collect()
}

/// Fallback recorder used when the Replay collector is disabled/unavailable.
/// It writes the same events to a local JSONL file; no network and no silent
/// loss.
#[derive(Debug, Clone)]
pub struct LocalRecorder {
    pub directory: PathBuf,
}

impl LocalRecorder {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub fn append(&self, run_id: &str, events: &[ReplayEvent]) -> TvResult<PathBuf> {
        std::fs::create_dir_all(&self.directory)?;
        let path = self.directory.join(format!("{run_id}.jsonl"));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        use std::io::Write;
        for event in events {
            writeln!(file, "{}", serde_json::to_string(event)?)?;
        }
        Ok(path)
    }

    pub fn path_for(&self, run_id: &str) -> PathBuf {
        self.directory.join(format!("{run_id}.jsonl"))
    }

    pub fn read(&self, run_id: &str) -> TvResult<Vec<ReplayEvent>> {
        let path = self.path_for(run_id);
        if !path.exists() {
            return Err(TvError::NotFound(format!("recording {}", path.display())));
        }
        let text = std::fs::read_to_string(&path)?;
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).map_err(TvError::from))
            .collect()
    }

    pub fn list(&self) -> TvResult<Vec<(String, PathBuf)>> {
        if !self.directory.exists() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&self.directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("jsonl") {
                let id = path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .unwrap_or_default()
                    .to_string();
                entries.push((id, path));
            }
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1));
        Ok(entries)
    }
}

pub fn local_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tv_core::events::RunEvent;

    #[test]
    fn envelopes_become_replay_events() {
        let envelope = EventEnvelope {
            seq: 1,
            timestamp: chrono::Utc::now(),
            event: RunEvent::ToolCall {
                id: "1".into(),
                name: "read_file".into(),
                arguments: json!({"path":"a"}),
            },
        };
        let events = events_from_envelopes(&[envelope]);
        assert_eq!(events[0].kind, "tv.tool_call");
        assert_eq!(events[0].payload["event"]["name"], "read_file");
    }

    #[test]
    fn local_recorder_round_trips() {
        let temp = tempfile::tempdir().unwrap();
        let recorder = LocalRecorder::new(temp.path());
        let events = vec![ReplayEvent {
            kind: "tv.state".into(),
            timestamp: None,
            severity: None,
            source: None,
            payload: json!({"state":"planning"}),
        }];
        recorder.append("run-1", &events).unwrap();
        assert_eq!(recorder.read("run-1").unwrap().len(), 1);
        assert_eq!(recorder.list().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use serde_json::json;

    #[tokio::test]
    async fn replay_ingest_sends_expected_batch() {
        let app = Router::new().route(
            "/api/v1/ingest",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["application"], "techverse-agent");
                assert_eq!(body["sessionId"], "run-1");
                assert_eq!(body["events"].as_array().unwrap().len(), 2);
                Json(
                    json!({"recordingId": "run-1", "accepted": 2, "duplicates": 0, "rejected": []}),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = tv_core::config::ReplayConfig {
            enabled: true,
            base_url: format!("http://{addr}"),
            token_env: None,
            application: "techverse-agent".into(),
        };
        let adapter = ReplayAdapter::new(&config);
        let events = vec![
            ReplayEvent {
                kind: "tv.state".into(),
                timestamp: None,
                severity: None,
                source: None,
                payload: json!({"state":"planning"}),
            },
            ReplayEvent {
                kind: "tv.tool_call".into(),
                timestamp: None,
                severity: None,
                source: None,
                payload: json!({"name":"read_file"}),
            },
        ];
        let result = adapter.record("run-1", "task", &events).await.unwrap();
        assert_eq!(result.accepted, 2);
    }

    #[tokio::test]
    async fn replay_digest_requests_budget_and_checks_schema() {
        let app = Router::new().route(
            "/api/v1/recordings/run-1/digest",
            axum::routing::get(
                |axum::extract::Query(params): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    assert_eq!(params.get("budget").map(String::as_str), Some("900"));
                    Json(json!({"schema":"replay.digest/v1","recording":{"id":"run-1"}}))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = tv_core::config::ReplayConfig {
            enabled: true,
            base_url: format!("http://{addr}"),
            token_env: None,
            application: "techverse-agent".into(),
        };
        let adapter = ReplayAdapter::new(&config);
        let value = adapter.digest("run-1", 900).await.unwrap();
        assert_eq!(value["schema"], "replay.digest/v1");
    }
}
