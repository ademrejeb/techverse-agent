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
pub struct OllamaProvider {
    pub id: String,
    pub base_url: String,
    pub headers: BTreeMap<String, String>,
    pub client: Client,
}

impl OllamaProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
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
            headers,
            client,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    fn request(&self, url: &str) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(url)
            .header("content-type", "application/json");
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        request
    }

    fn body(&self, request: &ChatRequest) -> Value {
        let messages: Vec<Value> = request
            .messages
            .iter()
            .map(|message| {
                let role = match message.role {
                    Role::System => "system",
                    Role::User => "user",
                    Role::Assistant => "assistant",
                    Role::Tool => "tool",
                };
                let mut value = json!({ "role": role, "content": message.content });
                if !message.tool_calls.is_empty() {
                    value["tool_calls"] = Value::Array(
                        message
                            .tool_calls
                            .iter()
                            .map(|call| json!({ "function": { "name": call.name, "arguments": call.arguments } }))
                            .collect(),
                    );
                }
                value
            })
            .collect();
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| json!({
                "type": "function",
                "function": { "name": tool.name, "description": tool.description, "parameters": tool.parameters }
            }))
            .collect();
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "stream": false,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        if let Some(temperature) = request.temperature {
            body["options"] = json!({ "temperature": temperature });
        }
        body
    }
}

#[async_trait]
impl Provider for OllamaProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    fn capabilities(&self, _model: &str) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: false,
            tools: true,
            structured_output: true,
            vision: true,
            embeddings: true,
            rerank: false,
            model_listing: true,
            prompt_caching: false,
            reasoning: false,
            parallel_tool_calls: false,
        }
    }

    async fn chat(&self, request: ChatRequest) -> TvResult<ChatResponse> {
        let response = self
            .request(&self.endpoint("api/chat"))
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
        let message = value.get("message").cloned().unwrap_or(Value::Null);
        let mut calls = Vec::new();
        for (index, call) in message
            .get("tool_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let arguments = call
                .pointer("/function/arguments")
                .cloned()
                .unwrap_or(Value::Null);
            calls.push(ToolCall {
                id: format!("ollama_call_{index}"),
                name,
                arguments,
            });
        }
        let usage = Usage {
            input_tokens: value
                .get("prompt_eval_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            output_tokens: value.get("eval_count").and_then(Value::as_u64).unwrap_or(0) as u32,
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
                content: message
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                tool_calls: calls,
                ..Default::default()
            },
            usage,
            finish_reason: value
                .get("done_reason")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning: message
                .get("thinking")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    async fn list_models(&self) -> TvResult<Vec<ModelProfile>> {
        let mut request = self.client.get(self.endpoint("api/tags"));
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
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|model| {
                let id = model.get("name").and_then(Value::as_str)?.to_string();
                Some(ModelProfile {
                    provider: self.id.clone(),
                    display_name: id.clone(),
                    id,
                    context_window: 32_000,
                    max_output_tokens: 4096,
                    capabilities: self.capabilities(""),
                    input_cost_per_million: None,
                    output_cost_per_million: None,
                    local: true,
                    family: "local".into(),
                    latency_ms: None,
                    reliability: None,
                    notes: "Discovered from Ollama; context and tool support depend on the model and Modelfile.".into(),
                })
            })
            .collect())
    }

    async fn embed(&self, model: &str, inputs: &[String]) -> TvResult<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let response = self
            .request(&self.endpoint("api/embed"))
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
            .get("embeddings")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                TvError::Provider("Ollama embedding response has no embeddings".into())
            })?;
        let mut vectors = Vec::with_capacity(data.len());
        for item in data {
            let vector = item
                .as_array()
                .ok_or_else(|| TvError::Provider("Ollama embedding item is not an array".into()))?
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
