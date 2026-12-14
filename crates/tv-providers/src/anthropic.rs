use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};

use tv_core::{
    ChatRequest, ChatResponse, Message, ModelProfile, Provider, ProviderCapabilities, ProviderKind,
    Role, ToolCall, TvError, TvResult, Usage,
};

#[derive(Clone)]
pub struct AnthropicProvider {
    pub id: String,
    pub base_url: String,
    pub api_key: String,
    pub headers: BTreeMap<String, String>,
    pub client: Client,
}

impl AnthropicProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        headers: BTreeMap<String, String>,
        timeout_seconds: u64,
    ) -> TvResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_seconds.max(1)))
            .build()
            .map_err(|error| TvError::Provider(error.to_string()))?;
        Ok(Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            headers,
            client,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/v1/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(url)
            .header("content-type", "application/json")
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01");
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        request
    }

    fn body(&self, request: &ChatRequest) -> Value {
        let mut system = String::new();
        let mut messages = Vec::new();
        for message in &request.messages {
            match message.role {
                Role::System => {
                    if !system.is_empty() {
                        system.push_str("\n\n");
                    }
                    system.push_str(&message.content);
                }
                Role::User => messages.push(json!({ "role": "user", "content": message.content })),
                Role::Assistant => {
                    let mut blocks = Vec::new();
                    if !message.content.is_empty() {
                        blocks.push(json!({ "type": "text", "text": message.content }));
                    }
                    for call in &message.tool_calls {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": call.arguments,
                        }));
                    }
                    messages.push(json!({ "role": "assistant", "content": blocks }));
                }
                Role::Tool => messages.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                        "content": message.content,
                    }]
                })),
            }
        }
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.parameters,
                })
            })
            .collect();
        let mut body = json!({
            "model": request.model,
            "max_tokens": request.max_tokens.unwrap_or(4096),
            "messages": messages,
        });
        if !system.is_empty() {
            if request.prompt_cache {
                body["system"] = json!([{
                    "type": "text",
                    "text": system,
                    "cache_control": {"type": "ephemeral"}
                }]);
            } else {
                body["system"] = json!(system);
            }
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        body
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn capabilities(&self, _model: &str) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: false,
            tools: true,
            structured_output: false,
            vision: true,
            embeddings: false,
            rerank: false,
            model_listing: true,
            prompt_caching: true,
            reasoning: false,
            parallel_tool_calls: true,
        }
    }

    async fn chat(&self, request: ChatRequest) -> TvResult<ChatResponse> {
        let response = self
            .request(&self.endpoint("messages"))
            .json(&self.body(&request))
            .send()
            .await
            .map_err(|error| TvError::Provider(format!("{}: {error}", self.id)))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Provider(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Provider(format!(
                "{} returned HTTP {}: {}",
                self.id,
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 800)
            )));
        }
        let value: Value = serde_json::from_str(&text)?;
        let mut content = String::new();
        let mut calls = Vec::new();
        for block in value
            .get("content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => content.push_str(
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
                Some("tool_use") => {
                    calls.push(ToolCall {
                        id: block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        name: block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        arguments: block.get("input").cloned().unwrap_or(Value::Null),
                    });
                }
                _ => {}
            }
        }
        let usage = Usage {
            input_tokens: value
                .pointer("/usage/input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            output_tokens: value
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            cost_usd: None,
        };
        Ok(ChatResponse {
            model: value
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            message: Message {
                role: Role::Assistant,
                content,
                tool_calls: calls,
                ..Default::default()
            },
            usage,
            finish_reason: value
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning: None,
        })
    }

    async fn list_models(&self) -> TvResult<Vec<ModelProfile>> {
        let url = self.endpoint("models");
        let mut request = self
            .client
            .get(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01");
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|error| TvError::Provider(format!("{}: {error}", self.id)))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| TvError::Provider(error.to_string()))?;
        if !status.is_success() {
            return Err(TvError::Provider(format!(
                "{} model listing returned HTTP {}: {}",
                self.id,
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 500)
            )));
        }
        let value: Value = serde_json::from_str(&text)?;
        Ok(value
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|model| {
                let id = model.get("id").and_then(Value::as_str)?.to_string();
                Some(ModelProfile {
                    provider: self.id.clone(),
                    display_name: model
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_string(),
                    id,
                    context_window: 200_000,
                    max_output_tokens: 8192,
                    capabilities: self.capabilities(""),
                    input_cost_per_million: None,
                    output_cost_per_million: None,
                    local: false,
                    family: "claude".into(),
                    latency_ms: None,
                    reliability: None,
                    notes: "Discovered from Anthropic; verify model-specific limits.".into(),
                })
            })
            .collect())
    }

    async fn test(&self) -> TvResult<String> {
        let models = self.list_models().await?;
        Ok(format!(
            "{} reachable; {} models discovered",
            self.id,
            models.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(prompt_cache: bool) -> ChatRequest {
        ChatRequest {
            model: "claude-test".into(),
            messages: vec![Message::system("stable system"), Message::user("hello")],
            tools: vec![],
            temperature: None,
            max_tokens: Some(128),
            response_format: None,
            stream: false,
            prompt_cache,
        }
    }

    #[test]
    fn prompt_cache_adds_anthropic_cache_control() {
        let provider = AnthropicProvider::new(
            "anthropic",
            "https://api.anthropic.com",
            "test",
            BTreeMap::new(),
            10,
        )
        .unwrap();
        let cached = provider.body(&request(true));
        assert_eq!(cached["system"][0]["cache_control"]["type"], "ephemeral");
        let plain = provider.body(&request(false));
        assert_eq!(plain["system"], "stable system");
    }
}
