use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};

use tv_core::{
    ChatRequest, ChatResponse, Message, ModelProfile, Provider, ProviderCapabilities, ProviderKind,
    StreamEvent, ToolCall, TvError, TvResult, Usage,
};

#[derive(Clone)]
pub struct OpenAiProvider {
    pub id: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub organization: Option<String>,
    pub client: Client,
}

impl OpenAiProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
        headers: BTreeMap<String, String>,
        organization: Option<String>,
        timeout_seconds: u64,
    ) -> TvResult<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_seconds.max(1)))
            .build()
            .map_err(|error| TvError::Provider(error.to_string()))?;
        Ok(Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            headers,
            organization,
            client,
        })
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(url)
            .header("content-type", "application/json");
        if let Some(key) = &self.api_key {
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }
        }
        if let Some(org) = &self.organization {
            request = request.header("OpenAI-Organization", org);
        }
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        request
    }

    fn get(&self, url: &str) -> reqwest::RequestBuilder {
        let mut request = self.client.get(url);
        if let Some(key) = &self.api_key {
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }
        }
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        request
    }

    fn body(&self, request: &ChatRequest, stream: bool) -> Value {
        let messages: Vec<Value> = request.messages.iter().map(message_json).collect();
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                })
            })
            .collect();
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "stream": stream,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = json!("auto");
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(format) = &request.response_format {
            body["response_format"] = format.clone();
        }
        body
    }
}

fn message_json(message: &Message) -> Value {
    let role = match message.role {
        tv_core::Role::System => "system",
        tv_core::Role::User => "user",
        tv_core::Role::Assistant => "assistant",
        tv_core::Role::Tool => "tool",
    };
    let mut value = json!({ "role": role, "content": message.content });
    if !message.tool_calls.is_empty() {
        value["tool_calls"] = Value::Array(
            message
                .tool_calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": call.arguments.to_string(),
                        }
                    })
                })
                .collect(),
        );
    }
    if let Some(id) = &message.tool_call_id {
        value["tool_call_id"] = json!(id);
    }
    if let Some(name) = &message.name {
        value["name"] = json!(name);
    }
    value
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
    }

    fn capabilities(&self, _model: &str) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: true,
            tools: true,
            structured_output: true,
            vision: true,
            embeddings: true,
            rerank: false,
            model_listing: true,
            prompt_caching: true,
            reasoning: true,
            parallel_tool_calls: true,
        }
    }

    async fn chat(&self, request: ChatRequest) -> TvResult<ChatResponse> {
        let url = format!("{}/chat/completions", self.base_url);
        let response = self
            .request(&url)
            .json(&self.body(&request, false))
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
        parse_response(&self.id, &text)
    }

    async fn stream_chat(
        &self,
        request: ChatRequest,
        sender: tokio::sync::mpsc::Sender<StreamEvent>,
    ) -> TvResult<()> {
        let url = format!("{}/chat/completions", self.base_url);
        let response = self
            .request(&url)
            .json(&self.body(&request, true))
            .send()
            .await
            .map_err(|error| TvError::Provider(format!("{}: {error}", self.id)))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(TvError::Provider(format!(
                "{} returned HTTP {}: {}",
                self.id,
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 800)
            )));
        }
        let mut stream = response.bytes_stream();
        let mut buffer = String::new();
        let mut usage = Usage::default();
        let mut calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| TvError::Provider(error.to_string()))?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(index) = buffer.find('\n') {
                let line = buffer[..index].trim().to_string();
                buffer = buffer[index + 1..].to_string();
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    for (_, (id, name, arguments)) in calls {
                        let arguments =
                            serde_json::from_str(&arguments).unwrap_or(Value::String(arguments));
                        let _ = sender
                            .send(StreamEvent::ToolCall {
                                id,
                                name,
                                arguments,
                            })
                            .await;
                    }
                    let _ = sender.send(StreamEvent::Done { usage }).await;
                    return Ok(());
                }
                let Ok(value) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                if let Some(usage_value) = value.get("usage") {
                    usage = parse_usage(usage_value);
                }
                let Some(choice) = value.get("choices").and_then(|value| value.get(0)) else {
                    continue;
                };
                if let Some(content) = choice.pointer("/delta/content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        let _ = sender
                            .send(StreamEvent::Delta {
                                content: content.to_string(),
                            })
                            .await;
                    }
                }
                if let Some(tool_calls) = choice
                    .pointer("/delta/tool_calls")
                    .and_then(Value::as_array)
                {
                    for call in tool_calls {
                        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let entry = calls.entry(index).or_default();
                        if let Some(id) = call.get("id").and_then(Value::as_str) {
                            entry.0 = id.to_string();
                        }
                        if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                            entry.1.push_str(name);
                        }
                        if let Some(args) =
                            call.pointer("/function/arguments").and_then(Value::as_str)
                        {
                            entry.2.push_str(args);
                        }
                    }
                }
            }
        }
        let _ = sender.send(StreamEvent::Done { usage }).await;
        Ok(())
    }

    async fn list_models(&self) -> TvResult<Vec<ModelProfile>> {
        let url = format!("{}/models", self.base_url);
        let response = self
            .get(&url)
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
        let data = value
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(data
            .into_iter()
            .filter_map(|model| {
                let id = model.get("id").and_then(Value::as_str)?.to_string();
                Some(ModelProfile {
                    provider: self.id.clone(),
                    display_name: id.clone(),
                    id,
                    context_window: 32_000,
                    max_output_tokens: 4096,
                    capabilities: self.capabilities(""),
                    input_cost_per_million: None,
                    output_cost_per_million: None,
                    local: false,
                    family: String::new(),
                    latency_ms: None,
                    reliability: None,
                    notes: "Discovered from provider; verify context and capability metadata before routing critical work.".into(),
                })
            })
            .collect())
    }

    async fn embed(&self, model: &str, inputs: &[String]) -> TvResult<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/embeddings", self.base_url);
        let response = self
            .request(&url)
            .json(&json!({"model": model, "input": inputs}))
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
                "{} embeddings returned HTTP {}: {}",
                self.id,
                status.as_u16(),
                tv_core::util::truncate_chars(&text, 500)
            )));
        }
        let value: Value = serde_json::from_str(&text)?;
        let data = value
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| TvError::Provider("embedding response has no data".into()))?;
        let mut vectors = Vec::with_capacity(data.len());
        for item in data {
            let vector = item
                .get("embedding")
                .and_then(Value::as_array)
                .ok_or_else(|| TvError::Provider("embedding item has no vector".into()))?
                .iter()
                .map(|value| value.as_f64().unwrap_or(0.0) as f32)
                .collect::<Vec<f32>>();
            vectors.push(vector);
        }
        Ok(vectors)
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

fn parse_response(provider: &str, text: &str) -> TvResult<ChatResponse> {
    let value: Value = serde_json::from_str(text)?;
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| {
            TvError::Provider(format!(
                "{provider} response has no choices: {}",
                tv_core::util::truncate_chars(text, 500)
            ))
        })?;
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let content = content_string(message.get("content"));
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{index}"));
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let arguments = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .map(|raw| {
                    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
                })
                .unwrap_or(Value::Null);
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }
    let usage = value.get("usage").map(parse_usage).unwrap_or_default();
    Ok(ChatResponse {
        model: value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        message: Message {
            role: tv_core::Role::Assistant,
            content,
            tool_calls,
            ..Default::default()
        },
        usage,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        reasoning: message
            .get("reasoning_content")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn content_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn parse_usage(value: &Value) -> Usage {
    Usage {
        input_tokens: value
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        output_tokens: value
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cost_usd: value.get("cost").and_then(Value::as_f64),
    }
}
