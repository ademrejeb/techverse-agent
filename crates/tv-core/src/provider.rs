use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::TvResult;
use crate::models::{ChatRequest, ChatResponse, ModelProfile, ProviderCapabilities, ProviderKind};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Delta {
        content: String,
    },
    Reasoning {
        content: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    Done {
        usage: crate::models::Usage,
    },
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        output: String,
    },
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self, model: &str) -> ProviderCapabilities;
    async fn chat(&self, request: ChatRequest) -> TvResult<ChatResponse>;

    async fn stream_chat(
        &self,
        _request: ChatRequest,
        _sender: tokio::sync::mpsc::Sender<StreamEvent>,
    ) -> TvResult<()> {
        Err(crate::error::TvError::Unsupported(
            "streaming is not implemented for this provider".into(),
        ))
    }

    async fn list_models(&self) -> TvResult<Vec<ModelProfile>> {
        Ok(Vec::new())
    }

    /// Optional embedding interface. Providers that do not implement it return
    /// `Unsupported`; memory retrieval then falls back to FTS.
    async fn embed(&self, _model: &str, _inputs: &[String]) -> TvResult<Vec<Vec<f32>>> {
        Err(crate::error::TvError::Unsupported(
            "embeddings are not implemented for this provider".into(),
        ))
    }

    async fn test(&self) -> TvResult<String>;
}
