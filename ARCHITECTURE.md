# Ultimate Router — Architecture & Engineering Guide

This document details the internal architecture, data flows, protocol translation semantics, routing algorithms, fault-isolation state machines, storage cryptography, headless desktop verification pipeline, and UI engineering standards of **[Ultimate Router](https://github.com/psb-001/ultimaterouter)**.

- **Repository**: [`https://github.com/psb-001/ultimaterouter`](https://github.com/psb-001/ultimaterouter)
- **Default Gateway Endpoint**: `http://127.0.0.1:3456` (`ur_core::DEFAULT_HOST` / `ur_core::DEFAULT_PORT`, loopback-only by default)
- **Verified Scope**: 9 Rust 2024 crates · **574** providers (**5,540** models, 3,094 unique, **41** OAuth flows) · **42** coding agents (**29** atomic patchers, **10** presets) · **14** wire formats · **17** thinking formats · **22** combo strategies · **160** workspace unit & integration tests passing with `-D warnings`

---

## Table of Contents

1. [System Topology & Crate Boundaries](#1-system-topology--crate-boundaries)
2. [End-to-End Request Lifecycle](#2-end-to-end-request-lifecycle)
3. [Protocol Translation Matrix](#3-protocol-translation-matrix)
4. [8-Step Routing Precedence](#4-8-step-routing-precedence)
5. [3-Layer Resilience State Machine](#5-3-layer-resilience-state-machine)
6. [SQLite Schema & Encryption at Rest](#6-sqlite-schema--encryption-at-rest)
7. [ToolHub MCP, A2A & Management Control Plane](#7-toolhub-mcp-a2a--management-control-plane)
8. [Rune Desktop & Headless Verification (`--snap`, `--tree`)](#8-rune-desktop--headless-verification---snap---tree)
9. [Cloudflare Kumo & Emil Kowalski UI Standards](#9-cloudflare-kumo--emil-kowalski-ui-standards)

---

## 1. System Topology & Crate Boundaries

Ultimate Router is a 9-crate Rust 2024 workspace (`resolver = "3"`) enforcing strict unidirectional dependency layering. Business logic, protocol codecs, routing engines, and cryptography are completely decoupled from HTTP transport (`ur-gateway`), CLI orchestration (`ur-cli`), and GPU rendering (`ur-desktop`).

```text
Layer 0 (Foundation)      ur-core
                            ├── IR, WireFormat (14), UltimateConfig, CCR Importer
                            ├── ThinkingLevel suffix parser, Token/Image estimator, Pricing
                            └── Telemetry, RouteTrace, LiveEvent, CircuitState

Layer 1 (Domain Engines)  ur-providers           ur-storage            ur-translators
                            ├── 574 providers      ├── SQLite WAL        ├── 14-format codecs
                            ├── 5,540 models       ├── AES-256-GCM       ├── 17 thinking formats
                            ├── 41 OAuth flows     ├── FTS5 BM25 archive ├── SseStreamTranslator
                            └── Local discovery    └── Optimistic locks  └── Bridges, Savers, PII

Layer 2 (Orchestration)   ur-routing                                   ur-agents
                            ├── 8-step RoutingEngine                     ├── 42 agent catalog
                            ├── Router.rules[] + JS bridge               ├── 29 atomic patchers
                            ├── 22 ComboStrategy resolvers               ├── 10 presets / packs
                            ├── 4 AccountSelectionPolicy modes           └── ANSI statusline
                            └── 3-layer ResilienceTracker

Layer 3 (Runtime)         ur-gateway
                            ├── Axum router (127.0.0.1:3456, 50 MiB limit, CORS, tracing)
                            ├── Single / Fusion / Pipeline execution engine
                            ├── ToolHub MCP (HTTP + SSE) & A2A endpoints
                            ├── Management REST API (/api/v1/*) + Live SSE (/api/v1/events)
                            └── Embedded Kumo Web Console (assets/console.html -> /ui)

Layer 4 (Binaries)        ur-cli (`ur` / `ultimaterouter`)             ur-desktop (`ur-desktop`)
                            ├── Daemon, agent launchers, setup           ├── Rune GPU studio (10 views)
                            ├── CCR import, route simulation             ├── Embedded Tokio gateway
                            └── Statusline hook, MCP stdio               └── Headless --snap / --tree
```

All runtime data defaults to `~/.ultimate-router/` (overridable via `ULTIMATE_ROUTER_HOME`), and `ur-gateway` binds exclusively to `127.0.0.1:3456` (`ur_core::DEFAULT_HOST` / `ur_core::DEFAULT_PORT`) unless explicitly configured otherwise:
- `config.json` — Active `UltimateConfig` (optional file mirror alongside SQLite `kv_store`)
- `ultimate-router.db` — SQLite WAL database (with `-wal` and `-shm` sidecars)
- `.master.key` — 256-bit AES-GCM master key (`chmod 0600` on Unix)
- `service.json` — Active daemon PID/host/port lease (`chmod 0600` on Unix)

### 1.1 Verified Test Coverage (`160` Workspace Tests)

Every crate maintains deterministic, zero-warning test coverage (`RUSTFLAGS="-D warnings" cargo test --workspace`):

| Crate | Tests | Primary Coverage |
| :--- | :---: | :--- |
| `ur-core` | 22 | Canonical IR, 14 wire formats, thinking suffixes, token/image estimators, pricing, CCR v1–v3 import |
| `ur-providers` | 13 | 574-provider / 5,540-model catalog indexing, 41 OAuth PKCE/Device flows, upstream request builder, local discovery |
| `ur-storage` | 16 | SQLite WAL migrations, AES-256-GCM encryption & redaction, SHA-256 API keys, optimistic locks, FTS5 BM25 archive |
| `ur-translators` | 13 | 14-format inbound/outbound codecs, stateful SSE/NDJSON translation, 17 thinking formats, bridges, 6 token savers, streaming PII vault |
| `ur-routing` | 16 | 8-step precedence, sandboxed rule scripts, 22 combo strategies, 4 account policies, 3-layer resilience state machine |
| `ur-agents` | 14 | 42-agent catalog, local detection, 29 atomic `.ur.bak` patchers + rollback, 10 presets/Mode Packs, ANSI statusline |
| `ur-gateway` | 8 | End-to-end Axum inference, Single/Fusion/Pipeline execution, empty-stream failover, MCP/A2A, Management REST & SSE |
| `ur-cli` | 15 | CLI unit tests (6) + black-box binary integration tests (9): daemon, providers, combos, rules, CCR import, keys, statusline |
| `ur-desktop` | 43 | Kumo Light/Dark token contracts, Emil Kowalski motion invariants, all 11 headless scenes with `strict_keys(true)` & `⌘K` |
| **Total** | **160** | **100% passing across all 9 workspace crates** |

---

## 2. End-to-End Request Lifecycle

Every inference request entering `ur-gateway` flows through a deterministic 10-stage pipeline in `crates/ur-gateway/src/executor.rs`:

```text
  Client (Claude Code / Codex / Gemini CLI / OpenAI SDK / Ollama / Custom)
     │
     ▼  HTTP POST -> 127.0.0.1:3456 (50 MiB DefaultBodyLimit, CORS, TraceLayer)
  [1] Authentication (`inference::authenticate_request`)
     │  • Bearer / x-api-key / x-goog-api-key / api-key / ?key=
     │  • Constant-time check against server.api_key or SHA-256 client ApiKeyPolicy
     │  • Open local mode when neither server.api_key nor client keys are configured
     ▼
  [2] Inbound Wire Parsing (`ur_translators::parse_inbound`)
     │  • Decodes Anthropic / OpenAI Chat / OpenAI Responses / Gemini / Ollama / CustomJson
     │  • Produces CanonicalRequest (messages, system_parts, tools, thinking, images, metadata)
     ▼
  [3] Subagent Tag Extraction (`ur_translators::extract_subagent_model`)
     │  • Extracts & strips <CCR-SUBAGENT-MODEL>...</CCR-SUBAGENT-MODEL>
     │    or <UR-SUBAGENT-MODEL>...</UR-SUBAGENT-MODEL> before routing
     ▼
  [4] 8-Step Routing Decision (`ur_routing::RoutingEngine::route_async`)
     │  • Produces RouteDecision { execution_mode, candidates[], scenario, thinking, rewrites, trace }
     │  • Emits LiveEvent::RequestStarted + LiveEvent::RouteDecision on broadcast bus
     ▼
  [5] Rewrites & API Key Policy Enforcement
     │  • Applies matched rule RewriteOps (model, max_tokens, temperature, headers, system, thinking)
     │  • Enforces ApiKeyPolicy allowed_models, allowed_providers, rpm_limit, daily_budget_usd
     ▼
  [6] Fail-Open Token Saver (`ur_translators::compress_request`)
     │  • Runs configured TokenSaverMode (off | lite | rtk | caveman | ccr-trim | aggressive)
     │  • Records tokens_saved in RouteTrace without breaking tool_use/tool_result pairing
     ▼
  [7] Opt-In Reversible PII Redaction (`ur_translators::PiiVault`)
     │  • Replaces secrets, emails, SSNs, Luhn-valid credit cards, RFC 1918 private IPs
     │    with deterministic session tokens (<PII_SECRET_1>, <PII_EMAIL_1>, ...)
     ▼
  [8] Execution Mode Dispatch
     │  ├── ExecutionMode::Single   — Sequential failover across ordered ResolvedCandidates
     │  ├── ExecutionMode::Fusion   — Parallel panel via join_all() -> Judge synthesis
     │  └── ExecutionMode::Pipeline — Multi-stage sequential chaining (draft -> refine -> review)
     │
     │  Per upstream candidate attempt:
     │   a. Compatibility bridges (`apply_bridges`):
     │      • Reasoning coalescing + ThinkingSignatureCache signature restoration
     │      • Tool-result image hoisting (when target != AnthropicMessages)
     │      • 4-breakpoint cache_control anchoring (when target == AnthropicMessages)
     │   b. Proactive OAuth token refresh if oauth_expires_at is within 120s
     │   c. Outbound emission (`emit_outbound`) + 17-format thinking injection
     │   d. Upstream URL/auth/header construction (`ur_providers::resolve_upstream_request`)
     │   e. HTTP dispatch via reqwest (rustls-tls, gzip/brotli, server.proxy_url, api_timeout_ms)
     ▼
  [9] Response / Stream Translation & Detokenization
     │  ├── Streaming: SseStreamTranslator translates upstream SSE/NDJSON -> client SSE/NDJSON
     │  │     • Empty-stream failover: if upstream closes with 0 content/tool events and
     │  │       resilience.empty_stream_retry == true, transparently fails over to next candidate
     │  │     • Streaming-safe PII detokenization across split chunk boundaries
     │  │     • Mid-stream failure emits CCR-compatible `sse-terminal` error frame
     │  └── Non-streaming: parse_upstream_response -> detokenize_response -> emit_client_response
     │  • CCR response-model rewriting stamps requested_model back onto client responses
     ▼
 [10] Resilience Feedback, Telemetry & Persistence
        • Updates 3-layer ResilienceTracker (EWMA latency, circuit state, cooldown, lockout, LKGP)
        • Persists RequestLogEntry + updates usage_daily rollup in SQLite WAL
        • Archives user/assistant turns into FTS5 context_archive (when context_archive_enabled)
        • Broadcasts LiveEvent::RequestCompleted & CircuitStateChanged to Desktop & /ui SSE
```

---

## 3. Protocol Translation Matrix

All protocol translation passes through a normalized hub-and-spoke **Canonical IR** defined in `crates/ur-core/src/protocol.rs` (`CanonicalRequest`, `CanonicalResponse`, `CanonicalStreamEvent`, `ContentPart`, `TokenUsage`, `FinishReason`), avoiding an $O(N^2)$ matrix of pairwise translators.

### 3.1 The 14 Supported Wire Formats

| `WireFormat` | Ingress Endpoint(s) | Egress Family | Stream Framing | Notes |
| :--- | :--- | :--- | :--- | :--- |
| `openai-chat` | `/v1/chat/completions`, `/chat/completions`, `/v1/completions` | OpenAI Chat JSON | SSE (`data: {...}\n\n`, `[DONE]`) | Standard OpenAI-compatible dialect |
| `openai-responses` | `/v1/responses`, `/responses` | OpenAI Responses JSON | Named SSE (`response.*`) | Maps `input` items, `instructions`, `reasoning` |
| `anthropic-messages` | `/v1/messages`, `/messages`, `/v1/messages/count_tokens` | Anthropic Messages JSON | Named SSE (`message_start`, `content_block_*`, `message_stop`) | Preserves `thinking` signatures & 4-breakpoint `cache_control` |
| `gemini` | `/v1beta/models/{m}:{act}`, `/v1/models/{m}:{act}` | Google GenerateContent JSON | SSE (`?alt=sse`) | Handles `contents`, `systemInstruction`, `thought` parts |
| `gemini-cli` | `/v1beta/models/*` | Cloud Code Assist envelope | SSE | Wraps Gemini request/response envelopes for OAuth CLI |
| `vertex` | `/v1beta/models/*` | Vertex AI GenerateContent | SSE | Google ADC / OAuth regional endpoint routing |
| `ollama` | `/api/chat`, `/v1/api/chat`, `/api/tags` | Ollama Chat JSON | NDJSON (newline-delimited JSON) | Translates `options`, `think`, and NDJSON chunks |
| `codex` | `/v1/responses` | OpenAI Codex Responses | Named SSE (`response.*`) | Codex-specific OAuth headers & instructions bridge |
| `antigravity` | `/v1beta/models/*` | Antigravity envelope | SSE | Cloud IDE Gemini/Claude envelope support |
| `kiro` | OpenAI-compatible ingress | Kiro upstream bridge | SSE | OpenAI-compat IR with Kiro auth/header conventions |
| `cursor` | OpenAI-compatible ingress | Cursor upstream bridge | SSE | Cursor header & session adaptation |
| `clova` | OpenAI-compatible ingress | Naver CLOVA bridge | SSE | OpenAI-compat IR with CLOVA auth/headers |
| `web-session` | OpenAI-compatible ingress | Web-cookie session | SSE | Uses encrypted `cookie` credential at rest |
| `custom-json` | Auto-detected by payload keys | Custom compatible JSON | SSE / JSON | Sniffs `contents`, `input`, `system`, `options`, or Chat |

### 3.2 Stateful Streaming Translation (`SseStreamTranslator`)

`crates/ur-translators/src/sse.rs` implements a zero-copy-friendly state machine (`SseStreamTranslator`) that handles arbitrary TCP chunk fragmentation across line boundaries and protocol semantics:

- **Block Index Reconciliation**: Maps interleaved upstream `thinking` / `text` / `tool_use` deltas onto strictly monotonic Anthropic `content_block_start` / `content_block_delta` / `content_block_stop` indices and OpenAI `tool_calls[].index` / Responses `output_index`.
- **Usage Accumulation**: Merges incremental token snapshots (`input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`) across streaming chunks via `TokenUsage::merge_stream_snapshot`.
- **CCR Response-Model Rewriting**: Stamps the client's `requested_model` onto emitted frames so clients like Claude Code never reject responses routed to DeepSeek, Gemini, or OpenRouter.
- **Empty-Stream Failover**: In `executor.rs`, the gateway buffers/inspects the upstream stream until the first substantive event arrives; if the upstream drops cleanly with zero output and `resilience.empty_stream_retry` is enabled, it records a failure and transparently fails over to the next candidate before committing HTTP headers to the client.
- **Protocol-Native `sse-terminal` Errors**: If an error occurs after streaming has begun, `emit_terminal_error_bytes` emits a valid protocol-native terminal error frame (e.g., Anthropic `event: error`, OpenAI `data: {"error": ...}`, Gemini error JSON, or Ollama NDJSON error) so agent clients terminate gracefully rather than hanging.

### 3.3 Unified Thinking Suffixes & 17-Format Emitter

`ur_core::parse_model_spec_with_providers` extracts trailing parenthesized thinking directives (`(off)`, `(none)`, `(low)`, `(medium)`, `(high)`, `(xhigh)`, `(max)`, `(ultra)`, `(auto)`, or numeric budgets like `(16384)`) alongside either CCR comma syntax (`provider,model`) or slash syntax (`provider/model`). Non-thinking suffixes such as `custom-model(preview)` are left intact.

Default effort-to-budget mapping:

| Suffix | Enabled | Default Budget Tokens | OpenAI `reasoning_effort` |
| :--- | :---: | :---: | :---: |
| `(off)` / `(none)` / `(0)` | `false` | `None` / `0` | `None` (`"none"` on GPT-5/o-series) |
| `(auto)` | `true` | `None` (`-1` on Gemini) | `"medium"` |
| `(low)` | `true` | `2,048` | `"low"` |
| `(medium)` | `true` | `8,192` | `"medium"` |
| `(high)` | `true` | `16,384` | `"high"` |
| `(xhigh)` | `true` | `32,768` | `"xhigh"` |
| `(max)` | `true` | `65,536` | `"xhigh"` |
| `(ultra)` | `true` | `100,000` | `"xhigh"` |
| `(<N>)` | `N > 0` | `N` | Bucketed `low`/`medium`/`high`/`xhigh` |

`ur_translators::outbound::detect_thinking_format` and `apply_thinking_to_payload` translate canonical `ThinkingConfig` into **17 distinct upstream wire formats**:

| # | `ThinkingFormat` | Target Providers / Models | Wire Parameter Emitted |
| :-: | :--- | :--- | :--- |
| 1 | `AnthropicBudget` | Anthropic Messages, Bedrock | `thinking: { type: "enabled", budget_tokens }` (+ ensures `max_tokens > budget`, strips incompatible `temperature != 1.0`, `top_p`, `top_k`) |
| 2 | `AnthropicAdaptive` | Claude 4.6 adaptive mode | `thinking: { type: "adaptive" }`, `output_config: { effort }` |
| 3 | `OpenAiReasoningEffort` | OpenAI Chat, generic OpenAI-compat | `reasoning_effort: "low" \| "medium" \| "high" \| "xhigh"` |
| 4 | `OpenAiResponsesReasoning` | OpenAI Responses, Codex | `reasoning: { effort }` |
| 5 | `GeminiThinkingBudget` | Gemini 2.5, Vertex, Antigravity | `generationConfig.thinkingConfig: { thinkingBudget, includeThoughts: true }` |
| 6 | `GeminiThinkingLevel` | Gemini 3.x | `generationConfig.thinkingConfig.thinkingLevel` / `thinkingBudget` |
| 7 | `DeepSeekThinking` | DeepSeek v3.2+ | `thinking: { type: "enabled" \| "disabled" }` |
| 8 | `OpenRouterReasoning` | OpenRouter | `reasoning: { effort, max_tokens? }` or `{ enabled: false }` |
| 9 | `QwenEnableThinking` | Qwen, DashScope, Alibaba, ModelScope | `enable_thinking: bool`, optional `thinking_budget` |
| 10 | `GlmThinking` | Zhipu / GLM | `thinking: { type: "enabled" \| "disabled" }` |
| 11 | `MiniMaxReasoningSplit` | MiniMax M1/M2 | `reasoning_split: bool` |
| 12 | `XaiReasoningEffort` | xAI / Grok | `reasoning_effort: "low" \| "high"` (clamped to 2-level enum) |
| 13 | `GroqReasoning` | Groq | `reasoning_effort` + `reasoning_format: "parsed"` |
| 14 | `CerebrasReasoning` | Cerebras | `reasoning_effort` or `disable_reasoning: true` |
| 15 | `SiliconFlowThinking` | SiliconFlow, Novita, DeepInfra, Fireworks, Together | `enable_thinking` or `reasoning_effort` |
| 16 | `VolcengineThinking` | Volcengine, Doubao, Ark, Moonshot, Kimi | `thinking: { type: "enabled" \| "disabled" \| "auto" }` |
| 17 | `OllamaThink` | Ollama, LM Studio, vLLM, llama.cpp | `think: bool \| effort` |

### 3.4 Compatibility Bridges, Token Savers & Reversible PII Vault

- **Compatibility Bridges (`crates/ur-translators/src/bridges.rs`)**:
  1. **`<CCR-SUBAGENT-MODEL>` / `<UR-SUBAGENT-MODEL>` Extraction**: Strips inline subagent routing directives from system/user prompts so upstream models never see router control tags.
  2. **System Prompt Injection**: Supports `PrependSystem` / `AppendSystem` rule mutations without corrupting `system_parts` cache anchors.
  3. **Anthropic Reasoning Coalescing + `ThinkingSignatureCache`**: Merges adjacent `ContentPart::Thinking` blocks inside assistant turns and restores cryptographic signatures via a bounded 4,096-entry SHA-256 FIFO cache (ensuring multi-turn tool loops work even when clients drop signatures or switch models mid-thread).
  4. **Tool-Result Image Hoisting**: Non-Anthropic upstreams (OpenAI, DeepSeek, Groq) reject image blocks nested inside `tool_result` messages; Ultimate Router automatically hoists them into a synthetic companion user message while preserving tool-call IDs.
  5. **4-Breakpoint `cache_control` Anchoring**: Automatically places up to 4 Anthropic `{"type": "ephemeral"}` prompt-cache markers across system prompt, tool definitions, and recent conversation history when `resilience.cache_control_anchoring = true`.

- **6 Fail-Open Token Savers (`crates/ur-translators/src/compress.rs`)**:
  - `off` — No mutation.
  - `lite` — Whitespace normalization + duplicate system-prompt paragraph elimination.
  - `rtk` — `lite` + RTK-style CLI tool-output noise cleanup (ANSI stripping, progress bar/blank line collapse).
  - `caveman` — `lite` + concise output system guidance + head/tail tool-output truncation (`1,600` char limit: `800` head / `500` tail).
  - `ccr-trim` — Middle-turn conversation trimming keeping the initial anchor and the last 4 recent turns while strictly preserving `tool_use`/`tool_result` pairs.
  - `aggressive` — Combines `lite` + `rtk` + `3,000`-char head/tail tool truncation (`1,400` / `1,000`) + `ccr-trim`.

- **Reversible PII Redaction Vault (`crates/ur-translators/src/pii.rs`)**:
  - Opt-in (`resilience.pii_redaction_enabled = true`) per-request session vault detecting secrets/API keys (`<PII_SECRET_N>`), emails (`<PII_EMAIL_N>`), SSNs (`<PII_SSN_N>`), Luhn-validated credit cards (`<PII_CC_N>`), and RFC 1918 private IPv4 addresses (`<PII_IP_N>`).
  - **Streaming-Safe Detokenization**: `detokenize_stream_chunk` maintains a `pending` lookahead buffer that holds back incomplete `<PII_...` prefixes split across arbitrary SSE chunk boundaries until `>` arrives or the stream flushes.

---

## 4. 8-Step Routing Precedence

`ur_routing::RoutingEngine` (`crates/ur-routing/src/engine.rs`) evaluates every request through a strict, explainable **8-step precedence ladder** that produces a full `RouteTrace`:

```text
  RouteInput (model, tokens, images, tools, thinking, web_search, headers, profile, session)
     │
     ├─► 1. Explicit <CCR-SUBAGENT-MODEL> / <UR-SUBAGENT-MODEL> tag
     │       (when scenarios.subagent_tag_enabled == true)
     │
     ├─► 2. External CUSTOM_ROUTER_PATH JS script (route_async only)
     │       (Node.js child process, 1,500ms timeout, fail-open on error/timeout)
     │
     ├─► 3. Active Profile's bound rules (`profile.rule_ids`)
     │       (resolved via X-UR-Profile / X-Profile header or config.active_profile_id)
     │
     ├─► 4. Global composable `Router.rules[]`
     │       (enabled rules sorted by ascending `priority`, tie-broken by `id`)
     │
     ├─► 5. Named Combo match
     │       (model == combo.name, `combo:<name>`, `combo:<name>(level)`, or `auto`)
     │
     ├─► 6. Explicit direct target
     │       (CCR `provider,model` or 9router/OmniRoute `provider/model`)
     │
     ├─► 7. CCR Automatic Scenario Detection (exact priority order):
     │       webSearch  >  image  >  longContext (>= threshold)  >  think  >  background  >  default
     │
     └─► 8. Smart Catalog Auto-Match Fallback
             (O(1) lookup across ProviderRegistry::global() filtered by configured/healthy accounts)
```

> **Zero-Side-Effect Simulation**: `RoutingEngine::simulate()` runs the exact same decision logic with `simulate = true`, guaranteeing zero mutations to sticky round-robin counters, combo RR cursors, or session-affinity maps. It powers `ur rules simulate`, the `ur_simulate_route` MCP tool, and the Desktop/Web Live Route Simulator.

### 4.1 Composable `Router.rules[]` & Sandboxed Expression Engine

Each `RoutingRule` supports three `RuleMatchKind`s:
- `condition` — All `RuleCondition`s must match (logical AND) across **10 CCR v3 operators**: `eq`, `neq`, `contains`, `not-contains`, `starts-with`, `ends-with`, `regex` (bounded 1 MiB NFA against ReDoS), `gt`, `lt`, `in`.
- `model-prefix` — Strips a prefix from `model` and interpolates `{model}` / `$model` / `*` into `target` and `fallback_targets`.
- `script` — Evaluates a safe, zero-`unsafe` recursive-descent expression in pure Rust (e.g., `tokens > 60000 && has_tools`, `header["x-tier"] == "pro" || model in ["gpt-5", "o3"]`). Hard bounded at **4,096 chars**, **512 lexer tokens**, **AST depth 32**, and **512 evaluation steps** (fails closed on syntax/budget errors).

Matched rules can mutate requests via **9 `RewriteOp`s**: `set-model`, `set-temperature`, `set-max-tokens`, `set-header`, `remove-header`, `prepend-system`, `append-system`, `set-thinking`, `set-extra-param`.

### 4.2 All 22 Combo Strategies & Multi-Account Policies

`ComboResolver` (`crates/ur-routing/src/combos.rs`) resolves any `ComboConfig` into an `ExecutionMode` and ranked `Vec<ResolvedCandidate>`:

| Category | Strategies (`ComboStrategy`) |
| :--- | :--- |
| **Ordering & Distribution** | `priority`, `fallback`, `round-robin` (with `sticky_limit`), `weighted`, `p2c` (Power of Two Choices), `random`, `strict-random`, `least-used` |
| **Performance & Cost** | `cost-optimized` (using `ur_core::pricing`), `latency` (lowest EWMA ms), `lkgp` (Last Known Good Provider), `auto` (multi-factor weighted scoring) |
| **Quota & Window Aware** | `reset-aware`, `reset-window`, `expiry-first` (soonest OAuth/window expiry), `headroom` (highest remaining RPM/TPM/budget), `quota-weighted` |
| **Context & Cache Aware** | `context-optimized`, `cache-optimized` (FNV-1a prompt-prefix / session affinity for Anthropic/OpenAI prompt cache hits), `context-relay` (spills over to long-context targets above threshold) |
| **Multi-Model Orchestration** | `fusion` (`ExecutionMode::Fusion` — queries `panel` in parallel and synthesizes via `judge_model`), `pipeline` (`ExecutionMode::Pipeline` — sequential multi-stage execution) |

When a provider has multiple credentials configured, `AccountSelector` (`crates/ur-routing/src/accounts.rs`) rotates across eligible accounts using **4 policies** — `FillFirst`, `StickyRoundRobin { sticky_limit }`, `Weighted`, and `LeastUsed` — while enforcing per-account `quota_rpm`, `quota_tpm`, and `daily_budget_usd`.

---

## 5. 3-Layer Resilience State Machine

`ur_routing::ResilienceTracker` (`crates/ur-routing/src/resilience.rs`) isolates upstream faults across **three orthogonal layers** so an invalid model or single rate-limited API key never takes down an entire provider:

```text
                       Upstream Error (status_code, Retry-After, message)
                                             │
                       ┌─────────────────────┼─────────────────────┐
                       ▼                     ▼                     ▼
          [Layer 3: Model Lockout]  [Layer 2: Account Cooldown] [Layer 1: Provider Circuit]
          Trigger: HTTP 404 / 400    Trigger: HTTP 429 / 401 /   Trigger: HTTP 5xx / 529 /
          unsupported model or       403 / quota exceeded        timeout / transport error
          model-specific quota                                            │
                  │                          │                            ▼
          Scope: (account, model)    Scope: account_id          ┌──────────────────┐
          TTL: 300s default          Backoff:                   │     Closed       │◄──────────┐
          Sibling models & provider   min(base * 2^streak, max) └────────┬─────────┘           │
          remain 100% healthy!        (5s .. 300s) OR exact              │ >= threshold/2      │
                                      Retry-After / reset ts             │ OR >=35% err (>=4)  │
                                                                         ▼                     │
                                                                ┌──────────────────┐           │
                                                                │    Degraded      │───────────┼─ success
                                                                └────────┬─────────┘           │
                                                                         │ >= threshold (5)    │
                                                                         ▼                     │
                                                                ┌──────────────────┐           │
                                                                │      Open        │ (reject)  │
                                                                └────────┬─────────┘           │
                                                                         │ elapsed >= reset_secs (60s)
                                                                         ▼                     │
                                                                ┌──────────────────┐           │
                                                                │    HalfOpen      │───────────┘
                                                                └────────┬─────────┘   (probe ok)
                                                                         │ probe fails
                                                                         └──────────► back to Open
```

### Key Parameters & Mechanics

- **Layer 1 (Provider Circuit Breaker)**:
  - Tracks consecutive failures, consecutive successes, a rolling window of up to **100 outcomes / 300 seconds**, and **EWMA latency** ($\alpha = 0.25$).
  - Transitions `Closed -> Degraded` at `failure_threshold / 2` consecutive failures or $\ge 35\%$ rolling error rate (with $\ge 4$ samples).
  - Transitions to `Open` at `circuit_breaker_failure_threshold` (default `5`), rejecting traffic for `circuit_breaker_reset_secs` (default `60s`), then automatically promotes to `HalfOpen` for a single recovery probe.
  - Supports manual reset via `POST /api/v1/circuits/{provider_id}/reset`.
- **Layer 2 (Account Cooldown & Quotas)**:
  - Exponential backoff `cooldown_base_secs * 2^streak` capped at `cooldown_max_secs` (`5s`..`300s`), overridden immediately by upstream `Retry-After` or `x-ratelimit-reset`.
  - Maintains a 60-second sliding RPM/TPM rate window and UTC-date-rolled `daily_spend_usd`.
- **Layer 3 (Per-Model Lockout)**:
  - Keyed by `(account_id, normalized_model)` with a `300s` default TTL (cleared immediately if a request succeeds). Prevents a deprecated or restricted model from poisoning sibling models on the same credential.

---

## 6. SQLite Schema & Encryption at Rest

`ur-storage` embeds SQLite via `rusqlite` (`bundled`, `modern_sqlite`) and configures every connection (`crates/ur-storage/src/migrations.rs`) with production pragmas:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;
PRAGMA temp_store = MEMORY;
```

### 6.1 Versioned Schema Migrations

Migrations run idempotently inside transactions tracked by `schema_migrations(version, name, applied_at)`:

| Migration | Tables & Objects | Purpose |
| :---: | :--- | :--- |
| **v1 (`initial_core_schema`)** | `kv_store` | Persists the active `UltimateConfig` (`key = 'config_json'`) with SHA-256 optimistic-locking `revision` |
| | `provider_accounts` | Multi-account credentials (`encrypted_api_key`, `encrypted_oauth_access`, `encrypted_oauth_refresh`, `encrypted_cookie`), priority/weight, headers, models |
| | `combos` | Named 22-strategy combos (`name UNIQUE`, `strategy`, `config_json`) |
| | `routing_rules` | Priority-indexed `Router.rules[]` (`enabled`, `priority`, `rule_json`) |
| | `profiles` | Agent/workspace profiles (`name UNIQUE`, `agent_kind`, `profile_json`) |
| | `api_keys` | Gateway client keys storing **only** `key_prefix` + `key_hash` (unique SHA-256 hex digest, verified in constant time) + usage counters |
| | `request_logs` | Indexed audit log (`timestamp DESC`, `provider_id`, `model`, `api_key_id`) storing wire formats, TTFT, latency, 6 token counters, `cost_usd`, previews, and full `trace_json` |
| | `usage_daily` | Pre-aggregated `(date, provider_id, model)` rollups for fast analytics charts |
| | `quota_snapshots` | Latest upstream RPM/TPM/remaining-pct/reset snapshots per account |
| **v2 (`context_archive_fts5`)** | `context_archive` | Archived multi-provider session messages (`session_id`, `provider_id`, `model`, `role`, `content`, `summary`, `created_at`) |
| | `context_archive_fts` | External-content **FTS5** virtual table (`tokenize='porter unicode61'`) kept synchronized via `AFTER INSERT` / `DELETE` / `UPDATE` triggers (`context_archive_ai`, `ad`, `au`), queried with `-bm25(context_archive_fts)` relevance ranking |

### 6.2 AES-256-GCM Encryption at Rest (`SecretCipher`)

`crates/ur-storage/src/crypto.rs` transparently encrypts every secret field (`api_key`, `oauth_access_token`, `oauth_refresh_token`, `cookie`, and secrets embedded inside `kv_store.config_json`) before writing to disk:

- **Master Key Lifecycle**: Loaded from `<data_dir>/.master.key` (32 raw bytes, 64-char hex, or 32-byte base64). If absent, a cryptographically random 256-bit key is generated via `rand::rng()` and created atomically (`OpenOptions::create_new(true)` + `sync_all()` + Unix `0o600` permissions), safely handling concurrent startup races.
- **Ciphertext Envelope**: `enc:v1:<base64(nonce_12B || ciphertext || gcm_tag_16B)>` using a fresh random 96-bit nonce per encryption call. Tampered ciphertexts or mismatched keys fail authentication immediately.
- **Backward Compatibility & Redaction**: Legacy plaintext strings lacking the `enc:v1:` prefix pass through on read and are upgraded on next save. All management REST, MCP `ur://config`, and UI responses pass through `redact_config_secrets` / `redact_secret` (e.g., `sk-ant-...9a3f`), and `SecretCipher`'s `Debug` implementation prints `[REDACTED]`.

---

## 7. ToolHub MCP, A2A & Management Control Plane

### ToolHub MCP (`crates/ur-gateway/src/mcp_a2a.rs` + `ur mcp`)

Implements MCP protocol `2024-11-05` over **Streamable HTTP** (`POST /mcp`), **SSE** (`GET /mcp/sse`, advertising `/mcp` and streaming live `notifications/message` gateway telemetry), and **stdio** (`ur mcp`):

- **8 Built-in Tools**: `ur_status`, `ur_search_providers`, `ur_list_models`, `ur_simulate_route`, `ur_search_context_archive`, `ur_list_agents`, `ur_usage_summary`, `ur_health_check`.
- **4 Read-Only JSON Resources**: `ur://status`, `ur://config` (redacted), `ur://providers`, `ur://usage`.

### Agent-to-Agent (A2A) Protocol

- `GET /.well-known/agent.json` serves the A2A v0.2.0 Agent Card advertising skills (`multi-provider-routing`, `model-discovery`, `context-archive`, `gateway-telemetry`).
- `POST /a2a` handles JSON-RPC `agent/authenticatedExtendedCard`, `tasks/send` / `message/send`, and `tasks/get`.

### Management REST & Live Telemetry Stream

Served on the gateway listener (default `http://127.0.0.1:3456`), `/api/v1/*` (`crates/ur-gateway/src/management.rs`) exposes full redacted CRUD for providers, OAuth initiation, live upstream testing, local credential discovery, CCR import, scenarios, rules, simulation, combos, profiles, presets, 42-agent detection/patching, logs, usage timeseries, API keys, FTS5 archive search, and circuit resets — paired with a real-time broadcast SSE stream at `GET /api/v1/events` and the embedded Kumo Web Console at `GET /ui`.

---

## 8. Rune Desktop & Headless Verification (`--snap`, `--tree`)

`ur-desktop` (`crates/ur-desktop`) is a native GPU-rendered studio built on **Rune** (`rune` + `rune-kit`) with an embedded Tokio runtime bridge driving the local `ur-gateway` engine.

### 8.1 Studio Information Architecture (10 Views, 4 Groups)

Defined in `crates/ur-desktop/src/state.rs` (`NavPage`) and implemented across `crates/ur-desktop/src/views/`:

| Sidebar Section | Views |
| :--- | :--- |
| **Gateway** | `Overview` (`overview.rs`), `Providers` (`providers.rs`), `Routing` (`routing.rs`), `Combos` (`combos.rs`) |
| **Ecosystem** | `Agents` (`agents.rs`), `Fusion` (`fusion.rs`) |
| **Observability** | `Logs` (`logs.rs`), `Usage` (`usage.rs`) |
| **Control** | `Keys & MCP` (`keys_mcp.rs`), `Settings` (`settings.rs`) |

### 8.2 Deterministic Headless Verification (`--snap` & `--tree`)

Rune's `rune-devtools` drives the exact same `Runtime` and `Renderer` offscreen on a fixed virtual clock (always compiled in debug builds; opt-in via the `tooling` feature in release builds). Combined with `AppState::demo_seeded()` — which seeds deterministic timestamps, 7 provider accounts (including a `HalfOpen` circuit), 3 combos, 18 request logs with failover traces, 24h timeseries, and all 42 agents — every view can be verified structurally and pixel-for-pixel in CI without a window server:

```bash
# 1. Fast GPU-free widget & layout hierarchy dump (verifies text, bounds, clipping, keys)
cargo run -p ur-desktop -- --scene overview --tree /tmp/ur-overview-tree.json --size 1440x900

# 2. Pixel-accurate offscreen GPU PNG snapshot (Light & Dark modes at 2x Retina scale)
cargo run -p ur-desktop -- --scene overview --snap /tmp/ur-overview-light.png --theme light --size 1440x900 --scale 2
cargo run -p ur-desktop -- --scene overview --snap /tmp/ur-overview-dark.png  --theme dark  --size 1440x900 --scale 2

# 3. Target a specific studio scene or crop a single component by key
cargo run -p ur-desktop -- --scene providers --snap /tmp/ur-providers.png --size 1440x900
cargo run -p ur-desktop -- --scene overview --crop kpi-throughput --snap /tmp/ur-kpi.png --scale 2

# 4. Scripted multi-step interaction & animation timeline verification
cargo run -p ur-desktop -- --scene overview --script flow.json --tree /tmp/ur-flow.json --tree-at 0.0,0.25 --snap /tmp/ur-flow.png
```

| Flag | Purpose |
| :--- | :--- |
| `--tree [path.json]` | Dumps the full computed layout tree and element properties; bypasses GPU adapter/device initialization for ultra-fast structural assertions. |
| `--snap <path.png>` | Renders a deterministic offscreen GPU frame to PNG on a fixed virtual clock. |
| `--scene <id>` | Boots directly into one of 11 named deterministic studio scenes (+ `default` alias): `default`, `overview`, `providers`, `routing`, `combos`, `agents`, `fusion`, `logs`, `usage`, `keys`, `settings`, `palette`. |
| `--theme light\|dark` | Forces Cloudflare Kumo Light or Dark appearance tokens. |
| `--size WxH` / `--scale N` | Sets virtual viewport dimensions and HiDPI scale factor (`1` or `2`). |
| `--crop <key>` | Crops `--snap` output tightly to one keyed element's computed bounding rect. |
| `--script <file.json>` / `--tree-at T1,T2` | Replays deterministic pointer/keyboard scripts and samples layout trees at exact virtual timestamps or `mark:NAME` markers. |

---

## 9. Cloudflare Kumo & Emil Kowalski UI Standards

Both `ur-desktop` (`crates/ur-desktop/src/theme.rs`, `components.rs`) and the embedded Kumo Web Console (`crates/ur-gateway/assets/console.html`) enforce a shared visual and interaction contract verified by unit tests in `ur-desktop/src/theme.rs`.

### 9.1 Kumo 7-Tier Luminance Surface Hierarchy

| Surface Role | Light Mode | Dark Mode | Usage |
| :--- | :---: | :---: | :--- |
| `canvas` | `#fbfbfb` | `#030303` | Application page background |
| `elevated` | `#f8f8f8` | `#060606` | Outer elevated tray surface |
| `recessed` | `#f3f3f3` | `#0b0b0b` | Sidebar & `LayerCard` outer backdrop |
| `base` | `#ffffff` | `#0f0f0f` | Primary card & inner layer surface |
| `control` | `#ffffff` | `#171717` | Form inputs, secondary buttons, empty states |
| `overlay` | `#fbfbfb` | `#262626` | Floating menus, popovers, tooltips |
| `contrast` | `#060606` | `#fafafa` | High-contrast inverted badges/elements |

### 9.2 Split Brand Identity & Semantic Palette

- **Cobalt Blue (`#056dff` light / `#045ede` dark, hover `#1447e6`)**: Used exclusively for primary interactive controls, links, focus borders, and active indicators, topped with OKLCH-calibrated vertical sheen gradients (`#3c86ff` -> `#056dff` light; `#3879e5` -> `#045ede` dark) and crisp 1px outer rings.
- **Cloudflare Orange (`#f6821f`)**: Reserved strictly for the Ultimate Router geometric emblem and brand wordmark — never diluted onto generic buttons.
- **Semantic Status**: Success (`#009966` / `#00d492`), Warning (`#fa8900` / `#db6809`), Danger (`#fb2c36` / `#e7000b`), Info (`#2b7fff`), each paired with accessible tinted surfaces and contrast-checked text roles.
- **6-Series Chart Palette**: Cobalt `#4290f0`, Amber `#f5b647`/`#eeb720`, Rose `#e8649d`, Violet `#8d58ee`, Teal `#50c3b6`, Terracotta `#d37536`.

### 9.3 Typography & Concentric Geometry

- **Font Stack**: `InterVariable` (`Inter`) for UI and `IBM Plex Mono` for endpoints, model IDs, API keys, and logs.
- **Strict Weight Discipline**: Only weights **`400`**, **`500`**, and **`600`** are permitted across the entire `ty::*` scale (`12 / 13 / 14 / 16 / 20 / 24 / 30 px`) — **never `700`**.
- **Optical Tracking & Tabular Numerals**: Headings apply `-0.02em` tracking; body copy applies `-0.01em`. Every live counter, latency, token metric, cost, percentage, and timestamp wraps its style with `tabular(...)` (`'tnum' 1`) so digits never jitter horizontally on update.
- **Concentric `LayerCard` Corners**: Nested containers compute inner radii via `motion::concentric_radius(outer, padding) = max(outer - padding, 0.0)` — e.g., `12px` outer tray, `4px` padding, `8px` inner card — keeping nested curves optically parallel.

### 9.4 Emil Kowalski Motion & Craft Laws

| Constant / Law | Value | Design Intent |
| :--- | :--- | :--- |
| **Critically Damped Springs** | `SNAP` (`0.18s`, `bounce: 0.0`) · `SETTLE` (`0.24s`, `0.0`) · `GLIDE` (`0.32s`, `0.0`) | Crisp, physical, zero wobble (`bounce = 0.0` by default). |
| **Faster Exits Than Entrances** | `SNAP_EXIT` (`0.14s`) · `SETTLE_EXIT` (`0.18s`) · `GLIDE_EXIT` (`0.24s`) | Dismissals feel nimble and never lag behind user intent. |
| **Explicit Ease-Out / Drawer Curves** | `EASE_OUT (0.23, 1.0, 0.32, 1.0)` · `EASE_IN_OUT (0.77, 0.0, 0.175, 1.0)` · `EASE_DRAWER (0.32, 0.72, 0.0, 1.0)` | Immediate response on frame 1; `ease-in` (`Easing::EXIT`) is strictly forbidden for UI transitions. |
| **Tactile Press Feedback** | `PRESS_SCALE = 0.97` | Subtle, physical button depression — perceptible, never cartoonish. |
| **Instant Hover-In & Navigation** | Hover enter: `INSTANT`; exit: `100ms EASE_OUT` (`HOVER_EXIT`); sidebar/tab switch: `tx.instant()` | Zero perceived latency on frequent navigation and pointer sweeps. |
| **Accessibility** | `ui.reduced_motion` + CSS `@media (prefers-reduced-motion: reduce)` | Collapses non-essential motion cleanly across Desktop and Web Console. |
