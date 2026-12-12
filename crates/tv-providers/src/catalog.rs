use serde::{Deserialize, Serialize};

use tv_core::ProviderKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: ProviderKind,
    pub base_url: &'static str,
    pub api_key_env: Option<&'static str>,
    pub local: bool,
    pub notes: &'static str,
}

/// A curated catalog of integration *presets*. A preset is not a claim that
/// every endpoint or model behaves identically; capabilities are discovered or
/// declared in the model registry.
pub fn catalog() -> Vec<Preset> {
    use ProviderKind::*;
    vec![
        Preset { id: "openai", name: "OpenAI", kind: Openai, base_url: "https://api.openai.com/v1", api_key_env: Some("OPENAI_API_KEY"), local: false, notes: "Native OpenAI chat, tools, streaming." },
        Preset { id: "anthropic", name: "Anthropic", kind: Anthropic, base_url: "https://api.anthropic.com", api_key_env: Some("ANTHROPIC_API_KEY"), local: false, notes: "Native Messages API with tool use." },
        Preset { id: "google", name: "Google AI Studio (OpenAI compatibility)", kind: Openai, base_url: "https://generativelanguage.googleapis.com/v1beta/openai", api_key_env: Some("GEMINI_API_KEY"), local: false, notes: "OpenAI-compatible endpoint. Vertex AI requires Google auth and is not configured by this preset." },
        Preset { id: "azure-openai", name: "Azure OpenAI", kind: Openai, base_url: "https://YOUR-RESOURCE.openai.azure.com/openai/deployments/YOUR-DEPLOYMENT", api_key_env: Some("AZURE_OPENAI_API_KEY"), local: false, notes: "Set a deployment-specific base URL and api-version header; the preset is a template." },
        Preset { id: "mistral", name: "Mistral AI", kind: Openai, base_url: "https://api.mistral.ai/v1", api_key_env: Some("MISTRAL_API_KEY"), local: false, notes: "OpenAI-compatible chat." },
        Preset { id: "cohere", name: "Cohere", kind: Openai, base_url: "https://api.cohere.com/compatibility/v1", api_key_env: Some("COHERE_API_KEY"), local: false, notes: "Cohere compatibility endpoint; verify tool support per model." },
        Preset { id: "xai", name: "xAI", kind: Openai, base_url: "https://api.x.ai/v1", api_key_env: Some("XAI_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "deepseek", name: "DeepSeek", kind: Openai, base_url: "https://api.deepseek.com/v1", api_key_env: Some("DEEPSEEK_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "perplexity", name: "Perplexity", kind: Openai, base_url: "https://api.perplexity.ai", api_key_env: Some("PERPLEXITY_API_KEY"), local: false, notes: "Chat API; tool support varies by model." },
        Preset { id: "qwen", name: "Qwen / DashScope", kind: Openai, base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", api_key_env: Some("DASHSCOPE_API_KEY"), local: false, notes: "OpenAI-compatible compatibility mode." },
        Preset { id: "zhipu", name: "Zhipu AI", kind: Openai, base_url: "https://open.bigmodel.cn/api/paas/v4", api_key_env: Some("ZHIPU_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "moonshot", name: "Moonshot AI", kind: Openai, base_url: "https://api.moonshot.cn/v1", api_key_env: Some("MOONSHOT_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "minimax", name: "MiniMax", kind: Openai, base_url: "https://api.minimax.io/v1", api_key_env: Some("MINIMAX_API_KEY"), local: false, notes: "OpenAI-compatible; endpoint availability depends on account region." },
        Preset { id: "openrouter", name: "OpenRouter", kind: Openai, base_url: "https://openrouter.ai/api/v1", api_key_env: Some("OPENROUTER_API_KEY"), local: false, notes: "OpenAI-compatible gateway with model-level capability differences." },
        Preset { id: "groq", name: "Groq", kind: Openai, base_url: "https://api.groq.com/openai/v1", api_key_env: Some("GROQ_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "cerebras", name: "Cerebras", kind: Openai, base_url: "https://api.cerebras.ai/v1", api_key_env: Some("CEREBRAS_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "together", name: "Together AI", kind: Openai, base_url: "https://api.together.xyz/v1", api_key_env: Some("TOGETHER_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "fireworks", name: "Fireworks AI", kind: Openai, base_url: "https://api.fireworks.ai/inference/v1", api_key_env: Some("FIREWORKS_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "nvidia", name: "NVIDIA NIM", kind: Openai, base_url: "https://integrate.api.nvidia.com/v1", api_key_env: Some("NVIDIA_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "huggingface", name: "Hugging Face Inference", kind: Openai, base_url: "https://router.huggingface.co/v1", api_key_env: Some("HF_TOKEN"), local: false, notes: "OpenAI-compatible router; model availability varies." },
        Preset { id: "sambanova", name: "SambaNova", kind: Openai, base_url: "https://api.sambanova.ai/v1", api_key_env: Some("SAMBANOVA_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "nebius", name: "Nebius", kind: Openai, base_url: "https://api.studio.nebius.com/v1", api_key_env: Some("NEBIUS_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "novita", name: "Novita AI", kind: Openai, base_url: "https://api.novita.ai/v3/openai", api_key_env: Some("NOVITA_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "siliconflow", name: "SiliconFlow", kind: Openai, base_url: "https://api.siliconflow.cn/v1", api_key_env: Some("SILICONFLOW_API_KEY"), local: false, notes: "OpenAI-compatible." },
        Preset { id: "cloudflare", name: "Cloudflare Workers AI", kind: Openai, base_url: "https://api.cloudflare.com/client/v4/accounts/YOUR_ACCOUNT/ai/v1", api_key_env: Some("CLOUDFLARE_API_TOKEN"), local: false, notes: "Set the account-specific base URL; OpenAI-compatible subset." },
        Preset { id: "replicate", name: "Replicate", kind: Openai, base_url: "https://api.replicate.com/v1", api_key_env: Some("REPLICATE_API_TOKEN"), local: false, notes: "Replicate is not a drop-in chat API; use only if a compatible endpoint is configured." },
        Preset { id: "ollama", name: "Ollama", kind: Ollama, base_url: "http://127.0.0.1:11434", api_key_env: None, local: true, notes: "Native Ollama chat and model listing." },
        Preset { id: "lmstudio", name: "LM Studio", kind: Openai, base_url: "http://127.0.0.1:1234/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "llamacpp", name: "llama.cpp server", kind: Openai, base_url: "http://127.0.0.1:8080/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "vllm", name: "vLLM", kind: Openai, base_url: "http://127.0.0.1:8000/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "sglang", name: "SGLang", kind: Openai, base_url: "http://127.0.0.1:30000/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "localai", name: "LocalAI", kind: Openai, base_url: "http://127.0.0.1:8080/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "llama-swap", name: "llama-swap", kind: Openai, base_url: "http://127.0.0.1:9292/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local proxy." },
        Preset { id: "tgi", name: "Hugging Face TGI", kind: Openai, base_url: "http://127.0.0.1:8080/v1", api_key_env: None, local: true, notes: "OpenAI-compatible messages endpoint where enabled." },
        Preset { id: "mistralrs", name: "mistral.rs", kind: Openai, base_url: "http://127.0.0.1:8080/v1", api_key_env: None, local: true, notes: "OpenAI-compatible local server." },
        Preset { id: "litellm", name: "LiteLLM gateway", kind: Openai, base_url: "http://127.0.0.1:4000/v1", api_key_env: Some("LITELLM_API_KEY"), local: false, notes: "OpenAI-compatible gateway." },
        Preset { id: "custom", name: "Custom OpenAI-compatible endpoint", kind: Openai, base_url: "http://127.0.0.1:8000/v1", api_key_env: Some("TV_PROVIDER_API_KEY"), local: false, notes: "Bring any compatible endpoint." },
    ]
}

pub fn find(id: &str) -> Option<Preset> {
    catalog().into_iter().find(|preset| preset.id == id)
}
