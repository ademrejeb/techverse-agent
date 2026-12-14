# Providers, models and routing

## Native transports

| Protocol | Used by | Chat | Tools | Model listing | Streaming |
|---|---|---|---|---|---|
| OpenAI-compatible | OpenAI and most presets | yes | yes | `GET /models`; `POST /embeddings` | SSE supported; CLI `--stream` |
| Anthropic Messages | Anthropic | yes | yes | `GET /v1/models` | no; explicit prompt cache markers |
| Ollama native | Ollama | yes | yes (model-dependent) | `GET /api/tags` | no |

`ProviderCapabilities` is a starting capability profile. Model-level
`ModelConfig` can override tools/structured/vision/local and context. Do not
assume every OpenAI-compatible endpoint implements tools or structured output.

## Presets

The catalog includes:

- Cloud: OpenAI, Anthropic, Google AI Studio (OpenAI compatibility), Azure
  OpenAI template, Mistral, Cohere compatibility, xAI, DeepSeek, Perplexity,
  Qwen/DashScope, Zhipu, Moonshot, MiniMax.
- Gateways/platforms: OpenRouter, LiteLLM, Groq, Cerebras, Together, Fireworks,
  NVIDIA NIM, Hugging Face, SambaNova, Nebius, Novita, SiliconFlow, Cloudflare
  Workers AI, Replicate (compatibility caveat).
- Local: Ollama, LM Studio, llama.cpp server, vLLM, SGLang, LocalAI,
  llama-swap, Hugging Face TGI, mistral.rs.

Not every provider offers the same API. AWS Bedrock SigV4, Google Vertex auth and
Replicate's native prediction API are **not** implemented as native adapters.
Use an OpenAI-compatible gateway/proxy or a custom preset if the endpoint is
compatible.

## Onboarding

```bash
tv provider list
tv provider add openai
tv provider add anthropic
tv provider add openrouter
tv provider add ollama
tv provider add custom --name gateway --base-url http://127.0.0.1:9000/v1
tv provider test openai
tv provider models openai
```

Adding a provider attempts model discovery unless `--no-discover` is passed.
Discovered models get conservative metadata (`32k` context, `4096` output) and a
note to verify. Override them in config:

```toml
[[models]]
provider = "openai"
id = "gpt-5-codex"
display_name = "GPT-5 Codex"
context_window = 400000
max_output_tokens = 128000
tools = true
structured_output = true
input_cost_per_million = 1.25
output_cost_per_million = 10.0
```

## Credentials

Resolution order:

1. `api_key_env` environment variable.
2. Encrypted local credential under the provider name (or `<name>:api_key`).

Store encrypted credentials only when `TV_MASTER_KEY` or `TV_PASSPHRASE` is set:

```bash
TV_MASTER_KEY='...' tv provider add openai --api-key 'sk-...'
```

The key is never printed or written in plaintext. Without a passphrase, use
environment variables.

## Routing

```toml
[routing]
strategy = "balanced"
allow_escalation = true
max_retries = 2
budget_usd = 2.00
```

Strategies score candidates by context fit, tool/structured capability, local
flag, reliability, latency and estimated cost. `CheapestCapable` does not mean
"free if the model cannot do the task": capability filters run first.

Escalation only moves to a model with higher quality; it never silently
downgrades. Provider failures are retried (classified as retryable or fatal),
then a different configured model is tried, then escalation applies while the
retry budget allows. Every fallback is written to the report warnings and the
`model_selected` event.

### Roles

Assign concrete models to logical roles. Roles work alongside profiles and
task-kind routing; an explicit role pin wins, then a profile model, then normal
scoring.

```toml
[roles]
default    = "ollama/qwen2.5-coder:7b"
planner    = "anthropic/claude-sonnet-4"
coder      = "ollama/qwen2.5-coder:7b"
reviewer   = "anthropic/claude-sonnet-4"
fast       = "ollama/qwen2.5-coder:1.7b"
explorer   = "ollama/qwen2.5-coder:7b"
debugger   = "anthropic/claude-sonnet-4"
summarizer = "ollama/qwen2.5-coder:7b"
commit     = "ollama/qwen2.5-coder:1.7b"
vision     = "openai/gpt-4.1-mini"
embedding  = "ollama/nomic-embed-text"
```

`tv doctor` validates that every role points at a declared model. `planner`
and `reviewer` still fall back to `routing.planner_model` and
`routing.reviewer_model` when `[roles]` does not set them.

### Weak local models

When a local model declares a small context (≤16k) or a small-size id, the
runtime uses a compact instruction set, an essential tool subset, a lower output
cap and a 6k tool-result cap. This is deterministic harness compensation, not a
claim that the model is equivalent to a frontier model. Incomplete plans and
failed verification remain visible.

## Profiles

```bash
tv agent list
tv agent inspect engineer
```

Profiles are compositions of instructions, model, planner model, tools, skills,
temperature, max steps and context profile. A profile model overrides routing.

## Local models

```bash
ollama serve
ollama pull qwen2.5-coder:7b
tv provider add ollama
tv model discover
tv run "..." --mode local-efficient --profile engineer
```

The local-efficient mode gives the model small objectives and a limited tool
surface. The harness does not benchmark or guarantee a specific local model's
quality. Hardware-aware model-fit recommendations and inference tuning are
roadmap items, not implemented features.

## Limitations

- Streaming is OpenAI-compatible SSE; Anthropic/Ollama transports do not stream yet.
- Prompt caching: Anthropic adds `cache_control: {"type":"ephemeral"}` to the
  system block when `[context] prompt_cache = true`. OpenAI caching is
  provider-automatic; other compatible endpoints may ignore the flag.
- Anthropic does not provide embeddings; use an OpenAI-compatible or Ollama
  embedding model.
- Provider tokenizers are not used; token counts are conservative estimates.
- Embeddings use each provider's endpoint: OpenAI-compatible `POST /embeddings`,
  Ollama `POST /api/embed`. Anthropic is not an embedding provider.
- Pricing is metadata, not a live billing source.
- OAuth-based providers (Vertex, Bedrock, some gateways) need external setup.
