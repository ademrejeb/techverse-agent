# Research and design decisions

This is the research record for the harness. It distinguishes verified protocol
facts from product decisions and deliberately deferred features.

## Sources consulted

- Agent Skills specification: <https://agentskills.io/specification> and
  Anthropic's Agent Skills documentation:
  <https://platform.claude.com/docs/en/agents-and-tools/agent-skills/overview>.
  Skills are directories with a required `SKILL.md`; YAML frontmatter provides
  name/description discovery metadata, with progressive disclosure of the body.
- Model Context Protocol 2024-11-05 lifecycle:
  <https://modelcontextprotocol.io/specification/2024-11-05/basic/lifecycle> and
  tools: <https://modelcontextprotocol.io/specification/2024-11-05/server/tools>.
  Initialization is the first interaction; tool discovery is `tools/list`, tool
  execution is `tools/call`.
- Ollama tool calling and chat API: <https://docs.ollama.com/capabilities/tool-calling>
  and <https://docs.ollama.com/api/chat>.
- OpenAI-compatible chat/tool contracts and Anthropic Messages API were used as
  the protocol basis for the two native HTTP adapters. The implementation tests
  request/response parsing with mock servers rather than assuming compatibility.
- DSPy, llama.cpp, vLLM, SGLang, LM Studio, LiteLLM and OpenRouter were evaluated
  as ecosystem targets. They are supported through OpenAI-compatible endpoints
  where applicable; native runtime management is not implemented.

## Decisions

### Skills: SKILL.md, lazy by default

**Selected.** Parse frontmatter and load descriptions; include full bodies only
for relevant skills or via `load_skill`.

**Rejected.** Dumping every installed skill into every prompt. It increases cost
and makes weak models worse at following the current objective.

**Rejected.** Executing skill scripts automatically. Skills are instructions and
data; the runtime's tools and policy remain the execution boundary.

### MCP: stdio + basic HTTP, no OAuth

**Selected.** JSON-RPC initialize, `tools/list`, `tools/call`; tool prefixing and
approval.

**Deferred.** OAuth flows, resumable HTTP sessions, resource/prompt primitives and
sampling. The current implementation is enough for local tool servers and is
tested against a mock HTTP server.

### Providers: protocol adapters, not a universal SDK

**Selected.** One generic OpenAI-compatible transport, one native Anthropic
transport and one native Ollama transport. A catalog supplies base URLs and
environment names.

**Rejected.** Pretending every provider has identical tools/structured/vision
support. Capability metadata is explicit and can be overridden per model.

**Deferred.** AWS SigV4, Google Vertex auth, Replicate's native API, provider
tokenizers and live pricing APIs. Use a compatible gateway or a custom endpoint.

### Local models: shrink the task, not the truth

**Selected.** Local-efficient prompt mode, bounded tools, context trimming and
deterministic verification.

**Rejected.** Claiming a harness makes a weak model equivalent to a frontier
model. The README and docs state the limitation.

**Deferred.** Hardware profiling, model-fit recommendation, KV cache/speculative
decoding tuning and benchmark automation. These require runtime-specific work
and real measurements.

### Ecosystem: adapters over forks

**Selected.** Vaulta/TRICS/Replay through their real JSON/HTTP contracts; the
proprietary TechVerse engine as an optional external binary.

**Rejected.** Vendoring the proprietary engine into a MIT project. See
[ecosystem-audit.md](ecosystem-audit.md).

**Deferred.** Live contract tests across released binaries and editor diagnostics
from TRICS.

### Memory: SQLite FTS5, no vector database by default

**Selected.** Local SQLite, FTS5 plus exact search, provenance and project
scope. An optional embedding provider adds local cosine vector search; it is
not mandatory and falls back to lexical retrieval.

**Rejected.** A mandatory vector store or cloud embedding service. Vectors are
stored locally and filtered by model/dimension; retrieval is a bounded cosine
scan, not an ANN index, and the limitation is documented.

### Verification: evidence, not model claims

**Selected.** Tool results, exit codes, optional configured verification commands
and persisted run reports. The model is told not to claim unobserved results.

**Deferred.** A full evaluation harness with trajectory scoring and regression
gates. The current test suite verifies runtime behavior, not model quality.

## Research limitations

- No live benchmark of model quality was run. No performance numbers are
  fabricated.
- Protocol docs evolve. The MCP protocol version is pinned to `2024-11-05`;
  newer versions may require negotiation changes.
- Provider behavior can differ from protocol documentation; model metadata is
  user-overridable.
