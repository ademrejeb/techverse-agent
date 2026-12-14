use std::collections::BTreeMap;
use std::sync::Arc;

use tv_core::config::{ModelConfig, ProviderConfig};
use tv_core::credentials::CredentialStore;
use tv_core::models::{ModelProfile, ProviderCapabilities, ProviderKind};
use tv_core::{Config, Paths, Provider, TvError, TvResult};

use crate::anthropic::AnthropicProvider;
use crate::ollama::OllamaProvider;
use crate::openai::OpenAiProvider;

pub struct Registry {
    providers: BTreeMap<String, Arc<dyn Provider>>,
    pub models: Vec<ModelProfile>,
}

impl Registry {
    pub fn from_config(config: &Config, paths: &Paths) -> TvResult<Self> {
        let credentials = load_credentials(paths)?;
        let mut providers: BTreeMap<String, Arc<dyn Provider>> = BTreeMap::new();
        for (name, provider_config) in &config.providers {
            if !provider_config.enabled {
                continue;
            }
            let key = resolve_api_key(name, provider_config, credentials.as_ref());
            let provider = build_provider(name, provider_config, key)?;
            providers.insert(name.clone(), provider);
        }
        let models = config
            .models
            .iter()
            .map(model_from_config)
            .collect::<Vec<_>>();
        Ok(Self { providers, models })
    }

    pub fn from_providers(
        providers: BTreeMap<String, Arc<dyn Provider>>,
        models: Vec<ModelProfile>,
    ) -> Self {
        Self { providers, models }
    }

    pub fn provider(&self, name: &str) -> TvResult<Arc<dyn Provider>> {
        self.providers.get(name).cloned().ok_or_else(|| {
            TvError::Provider(format!("provider `{name}` is not configured or enabled"))
        })
    }

    pub fn provider_names(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }

    pub fn providers(&self) -> &BTreeMap<String, Arc<dyn Provider>> {
        &self.providers
    }

    pub async fn discover_models(&self) -> Vec<(String, TvResult<Vec<ModelProfile>>)> {
        let mut output = Vec::new();
        for (name, provider) in &self.providers {
            output.push((name.clone(), provider.list_models().await));
        }
        output
    }

    pub async fn test(&self, name: &str) -> TvResult<String> {
        self.provider(name)?.test().await
    }

    pub fn model_by_key(&self, key: &str) -> Option<&ModelProfile> {
        self.models
            .iter()
            .find(|model| model.key() == key || model.id == key)
    }
}

pub fn build_provider(
    name: &str,
    config: &ProviderConfig,
    api_key: Option<String>,
) -> TvResult<Arc<dyn Provider>> {
    match config.kind {
        ProviderKind::Openai | ProviderKind::Custom => Ok(Arc::new(OpenAiProvider::new(
            name,
            config.base_url.clone(),
            api_key,
            config.headers.clone(),
            config.organization.clone(),
            config.timeout_seconds,
        )?)),
        ProviderKind::Anthropic => {
            let key = api_key.unwrap_or_default();
            Ok(Arc::new(AnthropicProvider::new(
                name,
                config.base_url.clone(),
                key,
                config.headers.clone(),
                config.timeout_seconds,
            )?))
        }
        ProviderKind::Ollama => Ok(Arc::new(OllamaProvider::new(
            name,
            config.base_url.clone(),
            config.headers.clone(),
            config.timeout_seconds,
        )?)),
    }
}

pub fn resolve_api_key(
    name: &str,
    config: &ProviderConfig,
    credentials: Option<&CredentialStore>,
) -> Option<String> {
    if let Some(env) = &config.api_key_env {
        if let Ok(value) = std::env::var(env) {
            if !value.trim().is_empty() {
                return Some(value);
            }
        }
    }
    let store = credentials?;
    store
        .get(name)
        .or_else(|| store.get(&format!("{name}:api_key")))
        .map(str::to_string)
}

fn load_credentials(paths: &Paths) -> TvResult<Option<CredentialStore>> {
    let Some(passphrase) = Config::credentials_passphrase() else {
        return Ok(None);
    };
    if !paths.credentials.exists() {
        return Ok(None);
    }
    Ok(Some(CredentialStore::open(&paths.credentials, passphrase)?))
}

pub fn model_from_config(model: &ModelConfig) -> ModelProfile {
    ModelProfile {
        provider: model.provider.clone(),
        id: model.id.clone(),
        display_name: if model.display_name.is_empty() {
            model.id.clone()
        } else {
            model.display_name.clone()
        },
        context_window: model.context_window,
        max_output_tokens: model.max_output_tokens,
        capabilities: ProviderCapabilities {
            streaming: true,
            tools: model.tools,
            structured_output: model.structured_output,
            vision: model.vision,
            embeddings: model.embeddings,
            rerank: false,
            model_listing: true,
            prompt_caching: model.prompt_cache,
            reasoning: model.reasoning,
            parallel_tool_calls: model.parallel_tool_calls,
        },
        input_cost_per_million: model.input_cost_per_million,
        output_cost_per_million: model.output_cost_per_million,
        local: model.local,
        family: model.family.clone(),
        latency_ms: None,
        reliability: None,
        notes: model.notes.clone(),
    }
}

pub fn config_from_discovered(provider: &str, discovered: &ModelProfile) -> ModelConfig {
    ModelConfig {
        provider: provider.to_string(),
        id: discovered.id.clone(),
        display_name: discovered.display_name.clone(),
        context_window: discovered.context_window,
        max_output_tokens: discovered.max_output_tokens,
        tools: discovered.capabilities.tools,
        structured_output: discovered.capabilities.structured_output,
        vision: discovered.capabilities.vision,
        local: discovered.local,
        input_cost_per_million: discovered.input_cost_per_million,
        output_cost_per_million: discovered.output_cost_per_million,
        family: discovered.family.clone(),
        notes: discovered.notes.clone(),
        reasoning: discovered.capabilities.reasoning,
        embeddings: discovered.capabilities.embeddings,
        parallel_tool_calls: discovered.capabilities.parallel_tool_calls,
        prompt_cache: discovered.capabilities.prompt_caching,
    }
}
