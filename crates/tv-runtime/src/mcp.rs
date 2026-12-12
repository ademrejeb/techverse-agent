use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tracing::{info, warn};

use tv_core::config::McpServerConfig;
use tv_core::models::{RiskLevel, ToolDefinition, ToolResult};
use tv_core::{TvError, TvResult};

use crate::tools::{Tool, ToolContext};

const PROTOCOL_VERSION: &str = "2024-11-05";

enum Transport {
    Stdio {
        child: Box<Child>,
        stdin: ChildStdin,
        stdout: Box<BufReader<ChildStdout>>,
    },
    Http {
        client: reqwest::Client,
        url: String,
        headers: BTreeMap<String, String>,
        session_id: Option<String>,
    },
}

pub struct McpClient {
    name: String,
    transport: Box<Transport>,
    next_id: u64,
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if let Transport::Stdio { child, .. } = &mut *self.transport {
            let _ = child.start_kill();
        }
    }
}

impl McpClient {
    pub async fn connect(name: &str, config: &McpServerConfig) -> TvResult<Self> {
        if config.transport == "http" {
            let url = config
                .url
                .clone()
                .ok_or_else(|| TvError::Config(format!("MCP server `{name}` has no url")))?;
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(|error| TvError::Integration(error.to_string()))?;
            let mut server = Self {
                name: name.to_string(),
                transport: Box::new(Transport::Http {
                    client,
                    url,
                    headers: config.headers.clone(),
                    session_id: None,
                }),
                next_id: 0,
            };
            server
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": {},
                        "clientInfo": {"name": "techverse-agent", "version": tv_core::VERSION}
                    }),
                )
                .await?;
            server
                .notify("notifications/initialized", json!({}))
                .await?;
            Ok(server)
        } else {
            let command = config
                .command
                .clone()
                .ok_or_else(|| TvError::Config(format!("MCP server `{name}` has no command")))?;
            let mut child = Command::new(&command)
                .args(&config.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|error| {
                    TvError::Integration(format!(
                        "cannot start MCP server `{name}` ({command}): {error}"
                    ))
                })?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| TvError::Integration("MCP stdin unavailable".into()))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| TvError::Integration("MCP stdout unavailable".into()))?;
            let mut server = Self {
                name: name.to_string(),
                transport: Box::new(Transport::Stdio {
                    child: Box::new(child),
                    stdin,
                    stdout: Box::new(BufReader::new(stdout)),
                }),
                next_id: 0,
            };
            server
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": {},
                        "clientInfo": {"name": "techverse-agent", "version": tv_core::VERSION}
                    }),
                )
                .await?;
            server
                .notify("notifications/initialized", json!({}))
                .await?;
            Ok(server)
        }
    }

    pub async fn list_tools(&mut self) -> TvResult<Vec<ToolDefinition>> {
        let result = self.request("tools/list", json!({})).await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(tools
            .into_iter()
            .filter_map(|tool| {
                let name = tool.get("name").and_then(Value::as_str)?.to_string();
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("MCP tool")
                    .to_string();
                let parameters = tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}}));
                Some(ToolDefinition {
                    name,
                    description,
                    parameters,
                })
            })
            .collect())
    }

    pub async fn call_tool(&mut self, tool: &str, arguments: Value) -> TvResult<ToolResult> {
        let result = self
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await?;
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut content = String::new();
        if let Some(items) = result.get("content").and_then(Value::as_array) {
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if !content.is_empty() {
                            content.push('\n');
                        }
                        content
                            .push_str(item.get("text").and_then(Value::as_str).unwrap_or_default());
                    }
                    Some(kind) => content.push_str(&format!("[{kind} content omitted]")),
                    None => {}
                }
            }
        }
        if content.is_empty() {
            content = serde_json::to_string_pretty(&result)?;
        }
        Ok(ToolResult {
            ok: !is_error,
            content,
            metadata: result,
        })
    }

    pub async fn test(&mut self) -> TvResult<String> {
        let tools = self.list_tools().await?;
        Ok(format!(
            "MCP server `{}` initialized; {} tools discovered",
            self.name,
            tools.len()
        ))
    }

    async fn notify(&mut self, method: &str, params: Value) -> TvResult<()> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.send(&message).await
    }

    async fn request(&mut self, method: &str, params: Value) -> TvResult<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        match &mut *self.transport {
            Transport::Stdio { .. } => {
                self.send(&message).await?;
                self.receive(id).await
            }
            Transport::Http { .. } => self.http_request(&message).await,
        }
    }

    async fn http_request(&mut self, message: &Value) -> TvResult<Value> {
        let (client, url, headers, session_id) = match &mut *self.transport {
            Transport::Http {
                client,
                url,
                headers,
                session_id,
            } => (client, url, headers, session_id),
            _ => return Err(TvError::Integration("not an HTTP MCP transport".into())),
        };
        let mut request = client
            .post(url.as_str())
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (name, value) in headers.iter() {
            request = request.header(name, value);
        }
        if let Some(session) = session_id.as_deref() {
            request = request.header("mcp-session-id", session);
        }
        let response =
            request.json(message).send().await.map_err(|error| {
                TvError::Integration(format!("MCP HTTP request failed: {error}"))
            })?;
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            *session_id = Some(session.to_string());
        }
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Integration(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Integration(format!(
                "MCP HTTP server returned HTTP {}: {}",
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 500)
            )));
        }
        parse_json_or_sse(&text)
    }

    async fn send(&mut self, message: &Value) -> TvResult<()> {
        let text = serde_json::to_string(message)?;
        match &mut *self.transport {
            Transport::Stdio { stdin, .. } => {
                stdin.write_all(text.as_bytes()).await?;
                stdin.write_all(b"\n").await?;
                stdin.flush().await?;
                Ok(())
            }
            Transport::Http {
                client,
                url,
                headers,
                ..
            } => {
                let mut request = client
                    .post(url.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream");
                for (name, value) in headers.iter() {
                    request = request.header(name, value);
                }
                let response = request.json(message).send().await.map_err(|error| {
                    TvError::Integration(format!("MCP HTTP send failed: {error}"))
                })?;
                if !response.status().is_success() {
                    return Err(TvError::Integration(format!(
                        "MCP HTTP server returned {}",
                        response.status()
                    )));
                }
                Ok(())
            }
        }
    }

    async fn receive(&mut self, id: u64) -> TvResult<Value> {
        match &mut *self.transport {
            Transport::Stdio { stdout, .. } => {
                let mut line = String::new();
                loop {
                    line.clear();
                    let read =
                        tokio::time::timeout(Duration::from_secs(60), stdout.read_line(&mut line))
                            .await
                            .map_err(|_| {
                                TvError::Integration(format!(
                                    "MCP server `{}` timed out",
                                    self.name
                                ))
                            })?
                            .map_err(|error| TvError::Integration(error.to_string()))?;
                    if read == 0 {
                        return Err(TvError::Integration(format!(
                            "MCP server `{}` closed stdout",
                            self.name
                        )));
                    }
                    let value: Value = match serde_json::from_str(line.trim()) {
                        Ok(value) => value,
                        Err(_) => continue,
                    };
                    if value.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(error) = value.get("error") {
                            return Err(TvError::Integration(format!("MCP error: {error}")));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
            Transport::Http { .. } => Err(TvError::Integration(
                "HTTP MCP responses are handled in http_request".into(),
            )),
        }
    }
}

fn parse_json_or_sse(text: &str) -> TvResult<Value> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if value.get("error").is_some() {
            return Err(TvError::Integration(format!(
                "MCP error: {}",
                value["error"]
            )));
        }
        return Ok(value.get("result").cloned().unwrap_or(value));
    }
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" || data.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(data) {
            if let Some(error) = value.get("error") {
                return Err(TvError::Integration(format!("MCP error: {error}")));
            }
            return Ok(value.get("result").cloned().unwrap_or(value));
        }
    }
    Err(TvError::Integration(
        "MCP HTTP response was not JSON or SSE JSON".into(),
    ))
}

/// A tool proxied from an MCP server. The prefix prevents collisions and makes
/// provenance visible to the model and audit log.
pub struct McpToolProxy {
    pub server: String,
    pub tool_name: String,
    pub definition: ToolDefinition,
    pub client: Arc<Mutex<McpClient>>,
}

#[async_trait]
impl Tool for McpToolProxy {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }
    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }
    fn risk(&self, _args: &Value) -> RiskLevel {
        RiskLevel::Elevated
    }
    async fn execute(&self, args: Value, _context: &ToolContext) -> TvResult<ToolResult> {
        let mut client = self.client.lock().await;
        client.call_tool(&self.tool_name, args).await
    }
}

pub async fn connect_servers(
    config: &BTreeMap<String, McpServerConfig>,
) -> (
    Vec<Arc<dyn Tool>>,
    Vec<String>,
    Vec<(String, TvResult<String>)>,
) {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut names = Vec::new();
    let mut reports = Vec::new();
    for (name, server) in config {
        if !server.enabled {
            continue;
        }
        match McpClient::connect(name, server).await {
            Ok(mut client) => match client.list_tools().await {
                Ok(definitions) => {
                    let count = definitions.len();
                    let client = Arc::new(Mutex::new(client));
                    for definition in definitions {
                        let exposed =
                            format!("mcp__{}__{}", sanitize(name), sanitize(&definition.name));
                        names.push(exposed.clone());
                        tools.push(Arc::new(McpToolProxy {
                            server: name.clone(),
                            tool_name: definition.name.clone(),
                            definition: ToolDefinition {
                                name: exposed,
                                description: format!("[MCP {}] {}", name, definition.description),
                                parameters: definition.parameters,
                            },
                            client: client.clone(),
                        }));
                    }
                    info!(server = %name, "MCP server connected");
                    reports.push((name.clone(), Ok(format!("connected; {count} tools"))));
                }
                Err(error) => {
                    warn!(server = %name, error = %error, "MCP tool discovery failed");
                    reports.push((name.clone(), Err(error)));
                }
            },
            Err(error) => {
                warn!(server = %name, error = %error, "MCP connection failed");
                reports.push((name.clone(), Err(error)));
            }
        }
    }
    (tools, names, reports)
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_sse_results() {
        let json = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        assert!(parse_json_or_sse(json).unwrap().get("tools").is_some());
        let sse =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n\n";
        assert!(parse_json_or_sse(sse).unwrap().get("tools").is_some());
    }

    #[test]
    fn tool_names_are_sanitized() {
        assert_eq!(sanitize("my-server.tool"), "my_server_tool");
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use serde_json::json;

    async fn mock_mcp() -> String {
        let app = Router::new().route("/mcp", post(|Json(body): Json<Value>| async move {
            let id = body.get("id").cloned().unwrap_or(Value::Null);
            let result = match body.get("method").and_then(Value::as_str) {
                Some("initialize") => json!({"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "mock", "version": "1"}}),
                Some("tools/list") => json!({"tools": [{"name": "echo", "description": "echo text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}),
                Some("tools/call") => json!({"content": [{"type": "text", "text": "pong"}], "isError": false}),
                _ => json!({}),
            };
            Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/mcp")
    }

    #[tokio::test]
    async fn http_mcp_initializes_lists_and_calls_tools() {
        let url = mock_mcp().await;
        let config = McpServerConfig {
            transport: "http".into(),
            command: None,
            args: vec![],
            url: Some(url),
            headers: Default::default(),
            enabled: true,
        };
        let mut client = McpClient::connect("mock", &config).await.unwrap();
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools[0].name, "echo");
        let result = client
            .call_tool("echo", json!({"text": "ping"}))
            .await
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.content, "pong");
    }
}
