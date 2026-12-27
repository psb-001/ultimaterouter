# Changelog

All notable changes to **Ultimate Router** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.2.1] - 2026-12-27

- Restrict management access to loopback, keep credentials out of agent setup responses, and enforce disabled keys and provider restrictions across fallback routes.
- Fix daily budget resets, concurrent database upgrades, stale quota displays, and agent configuration previews and saves.
- Handle empty WorkBuddy finish reasons and provider errors in JSON and streaming responses. Rejected prompts no longer lock out healthy models.
- Maintain hourly usage totals incrementally, reuse compiled routing rules, and reduce repeated work in streaming and large model lists.

## [1.2.0] - 2026-12-27

- Manage models from multiple providers in one agent. Review additions and removals, undo edits and save the full list with a single backup.
- Keep model selection in the agent by default. Live routing is optional under Configuration details.
- Add multiple ChatGPT accounts without replacing the previous sign-in.
- Group Quota Tracker by provider and account, with remaining balances, reset times and separate local limits where available.

## [1.1.0] - 2026-12-26

- Add Mel Relay device sign-in, a searchable model catalog, automatic routing modes, streaming and tool calls.
- Add connection and model reasoning controls, context readouts, and opt-in single and batch inference tests. Tests can spend provider credits.
- Save exact model names by default, with optional live routes for Pi, OpenCode, Codex and Claude Code. Preserve Pi's plain model ID when effort is pinned.
- Update ChatGPT and Codex sign-in, account headers and response handling. Add Kilo Code and MegaBrain device approval.
- Align desktop, menu bar and web console branding.

## [1.0.1] - 2026-12-25

Patch release focused on desktop sign-in, saved agent setups, and accurate installation detection.

### Fixed
- **Saved agent setup survives restarts**: `ur-desktop` now persists the per-agent provider/model target and last used target in desktop SQLite KV, loads them on startup snapshots, and hydrates the Agents pickers and Save setup action on a fresh launch.
- **Accurate "Installed" detection**: `ur-agents` now requires a real executable binary, desktop app bundle executable, or editor extension manifest. Config files and leftover folders are reported as **Config only** and never as installed.
- **Pi launch command selects the saved model**: copied Pi command includes `--provider ultimate-router --model '<model>'`; saved model is read back from `~/.pi/agent/models.json`. OpenCode JSONC patching preserves comments and existing models.
- **Provider auth and headers**: refined OAuth metadata handling, browser/device-code sign-in flows, Tencent login support, and upstream header construction; `ur providers oauth` no longer overstates supported flows.
- **Gateway and console**: management, inference, and embedded Kumo console fixes; refreshed provider catalog and offline monochrome provider icon pack with attribution.

### Added
- **macOS menu bar status item** with live gateway, usage, CPU, and memory sampling.
- **Desktop browser sign-in loopback** and desktop OAuth wiring in `ur-desktop`.
- **Provider icon pack** (`provider_icons.json`) shared by desktop and web console, with license and credit files.
- **Regression tests** covering saved-setup hydration, KV round-trip, fresh Agents render, Pi snippet/readback, config-only detection, and gateway/provider behavior (181 workspace tests passing).

## [1.0.0] - 2026-12-20

Initial flagship release of **Ultimate Router** — a pure native Rust (Edition 2024, 9-crate workspace) LLM routing gateway, protocol translator, coding-agent manager, MCP/A2A ToolHub, Kumo Web Console, and GPU-rendered Rune Desktop Studio.

### Added

#### Core Foundation (`ur-core`)
- **Canonical Internal Representation (IR)** (`CanonicalRequest`, `CanonicalResponse`, `CanonicalStreamEvent`, `ContentPart`, `TokenUsage`, `FinishReason`) normalizing bidirectional protocol translation across all 14 wire formats.
- **Unified Model Specifier & Thinking Suffix Grammar** supporting both CCR comma syntax (`provider,model(level)`) and 9router/OmniRoute slash syntax (`provider/model(level)`) across `(off)`, `(none)`, `(low)`, `(medium)`, `(high)`, `(xhigh)`, `(max)`, `(ultra)`, `(auto)`, and explicit numeric budgets like `(16384)`.
- **Configuration Schema & CCR Parity**: `UltimateConfig` with `${ENV_VAR}` and `${VAR:-default}` interpolation, one-command CCR v1/v2/v3 config importer (`import_ccr_config`), token/image estimators, built-in model pricing lookup table, and structured telemetry (`RouteTrace`, `RequestLogEntry`, `LiveEvent`).

#### Provider Ecosystem (`ur-providers`)
- **574 Built-In AI Providers & 5,540 Models** (3,094 unique) embedded into an O(1)-indexed `ProviderRegistry` (`providers_catalog.json`), including **236 free-tier providers** and dynamic custom OpenAI/Anthropic-compatible nodes.
- **41 OAuth 2.0 Flows** supporting RFC 7636 PKCE (`S256`) and RFC 8628 Device Code authorization, proactive token refresh, and token application helpers.
- **Upstream Request Resolution & Probing**: Provider-aware URL/auth/header builder, live connectivity & model-discovery tester, and opt-in local discovery for environment variables, Ollama, and LM Studio.

#### Encrypted Persistence & Context Archive (`ur-storage`)
- **Embedded SQLite WAL Storage** (`~/.ultimate-router/ultimate-router.db`) with idempotent versioned migrations, `kv_store` SHA-256 optimistic revision locking, `request_logs`, `usage_daily` rollups, and `quota_snapshots`.
- **AES-256-GCM Encryption at Rest** (`SecretCipher`) encrypting API keys, OAuth access/refresh tokens, and session cookies using `enc:v1:` envelopes with fresh 96-bit nonces and an atomically created `0600` 256-bit `~/.ultimate-router/.master.key`.
- **SHA-256 Client API Keys & Secret Redaction**: Constant-time client key verification with per-key allowlists, RPM limits, and daily USD budgets, plus pervasive `redact_secret` / `redact_config_secrets` masking.
- **SQLite FTS5 Context Archive**: Multi-provider conversation archive (`porter unicode61` tokenizer, synchronized triggers) with BM25 relevance ranking.

#### Wire Translators, Bridges, Token Savers & PII Vault (`ur-translators`)
- **14 Bidirectional Wire Formats**: `openai-chat`, `openai-responses`, `anthropic-messages`, `gemini`, `gemini-cli`, `vertex`, `ollama`, `codex`, `antigravity`, `kiro`, `cursor`, `clova`, `web-session`, and `custom-json`.
- **Stateful `SseStreamTranslator`**: Arbitrary TCP-chunk-safe SSE & NDJSON stream translation with monotonic block-index reconciliation, incremental usage merging, CCR response-model stamping, empty-stream failover detection, and protocol-native `sse-terminal` error frames.
- **17-Format Unified Thinking Emitter**: Translates canonical thinking directives across Anthropic Budget & Adaptive, OpenAI Chat/Responses, Gemini 2.5/3.x, DeepSeek, OpenRouter, Qwen, GLM, MiniMax, xAI, Groq, Cerebras, SiliconFlow, Volcengine/Moonshot, and Ollama.
- **Compatibility Bridges**: `<CCR-SUBAGENT-MODEL>` / `<UR-SUBAGENT-MODEL>` tag extraction and stripping, Anthropic reasoning coalescing with a 4,096-entry SHA-256 `ThinkingSignatureCache`, tool-result image hoisting for non-Anthropic upstreams, and 4-breakpoint `cache_control` prompt-cache anchoring.
- **6 Fail-Open Token Savers**: `off`, `lite`, `rtk`, `caveman`, `ccr-trim`, and `aggressive`, preserving `tool_use`/`tool_result` pairing integrity.
- **Opt-In Reversible PII Redaction Vault (`PiiVault`)**: Ephemeral per-session redaction of secrets, emails, validated SSNs, Luhn-valid credit cards, and RFC 1918 private IPs (`<PII_*_N>`) with streaming split-chunk lookahead detokenization.

#### Routing Engine, Combos & 3-Layer Resilience (`ur-routing`)
- **8-Step Explainable `RoutingEngine`** with zero-side-effect `simulate()` dry-runs: subagent tag -> `CUSTOM_ROUTER_PATH` JS hook (1,500 ms timeout) -> active profile rules -> global `Router.rules[]` -> named Combo -> explicit `provider,model` / `provider/model` -> CCR scenario detection (`webSearch` > `image` > `longContext` > `think` > `background` > `default`) -> catalog auto-match fallback.
- **Composable `Router.rules[]`**: `condition` (10 CCR v3 operators with 1 MiB NFA ReDoS cap), `model-prefix`, and zero-`unsafe` fail-closed sandboxed `script` expressions (4,096 chars / 512 tokens / depth 32 / 512 steps), paired with 9 `RewriteOp` mutations.
- **22 Combo Strategies**: `priority`, `fallback`, `round-robin`, `weighted`, `p2c`, `random`, `strict-random`, `least-used`, `cost-optimized`, `latency`, `lkgp`, `auto`, `reset-aware`, `reset-window`, `expiry-first`, `headroom`, `quota-weighted`, `context-optimized`, `cache-optimized`, `context-relay`, `fusion` (parallel panel + judge synthesis), and `pipeline` (multi-stage sequential chaining).
- **4 Multi-Account Selection Policies**: `fill-first`, `sticky-round-robin`, `weighted`, and `least-used` with RPM/TPM/daily-budget enforcement.
- **3-Layer `ResilienceTracker`**: Layer 1 Provider Circuit Breaker (`Closed` / `Degraded` / `Open` / `HalfOpen` with EWMA latency), Layer 2 Account Exponential Cooldown (`5s..300s` or upstream `Retry-After`), and Layer 3 Per-Model Lockout (`300s` TTL isolating bad models from sibling models).

#### Coding Agent Ecosystem (`ur-agents`)
- **42 Coding Agents, IDEs, Frameworks & Cloud/ACP Backends** (including Claude Code, Codex, Gemini CLI, OpenCode, Cursor, Cline, Roo Code, Kilo Code, Aider, Windsurf, Factory Droid, Qwen Code, Mistral Vibe, GitHub Copilot, Auggie, Amazon Q, and more) with local installation detection and 16 ACP-capable backends.
- **29 Atomic `.ur.bak`-Backed Auto-Patchers**: Dry-run previews, atomic temp-file-and-rename patching across JSON/TOML/YAML configs, and one-step backup rollback (`restore_agent_backup`).
- **10 Built-In Presets / Mode Packs**: 6 OmniRoute 16-factor Mode Packs (`ship-fast`, `cost-saver`, `quality-first`, `offline-friendly`, `reliability-first`, `free-tier-max`) plus 4 curated hybrid/multi-account/local templates (`claude-hybrid-deepseek`, `claude-hybrid-gemini`, `codex-multi-account`, `local-ollama-privacy`).
- **Claude Code ANSI Statusline Renderer** combining stdin session metrics with live gateway routing/cost telemetry.

#### Gateway Runtime, ToolHub MCP, A2A & Web Console (`ur-gateway`)
- **Production Axum HTTP/SSE Gateway** (`127.0.0.1:3456` default, 50 MiB body limit, CORS, HTTP tracing) serving Anthropic, OpenAI Chat/Completions/Responses, Google Gemini, Ollama, and specialty pass-through endpoints (embeddings, images, audio TTS/STT, rerank, search).
- **Single, Fusion & Pipeline Execution Engine** with proactive OAuth refresh (120 s lead window), empty-stream failover, streaming PII detokenization, and real-time `LiveEvent` broadcast SSE (`/api/v1/events`).
- **ToolHub MCP (`2024-11-05`) & A2A (`v0.2.0`)**: Streamable HTTP (`POST /mcp`) and SSE (`GET /mcp/sse`) exposing 8 tools (`ur_status`, `ur_search_providers`, `ur_list_models`, `ur_simulate_route`, `ur_search_context_archive`, `ur_list_agents`, `ur_usage_summary`, `ur_health_check`) and 4 resources (`ur://status`, `ur://config`, `ur://providers`, `ur://usage`), plus `GET /.well-known/agent.json` and `POST /a2a`.
- **Embedded Kumo Web Console (`/ui`)**: Zero-dependency single-file web console bundled inside the binary with Light/Dark Cloudflare Kumo themes, live SSE telemetry streaming, route simulation, and full management CRUD.

#### Native CLI (`ur-cli`)
- **`ur` & `ultimaterouter` Binaries**: Full command suite for daemon management (`start`, `stop`, `restart`, `serve`, `status` with `0600` `service.json` lease), UI & agent launchers (`ui`, `code`, `run`), catalog/account/OAuth/discovery (`providers`, `models`), routing & orchestration (`combos`, `rules`, `agents`, `preset`, `import-ccr`), governance & observability (`keys`, `logs`, `usage`, `statusline`), and stdio MCP server (`mcp`).

#### Native GPU Desktop Studio (`ur-desktop`)
- **Hardware-Accelerated Rune Desktop Application** with 10 studio views (`Overview`, `Providers`, `Routing`, `Combos`, `Agents`, `Fusion`, `Logs`, `Usage`, `Keys & MCP`, `Settings`), native macOS titlebar, collapsible icon-rail sidebar, zero-animation `⌘K` Command Palette, keyboard shortcuts (`⌘1`–`⌘0`, `⌘\`), live rolling RPS/TPS telemetry, and embedded Tokio `ur-gateway` bridge.
- **Cloudflare Kumo + Emil Kowalski Design & Motion System**: 7-tier luminance surfaces in Light and Dark modes, Cobalt/Orange split brand identity, strict 400/500/600 weight discipline with tabular numerals, concentric `LayerCard` geometry, critically damped springs, and reduced-motion support.
- **Deterministic Headless Verification**: 11 demo-seeded studio scenes (`overview`, `providers`, `routing`, `combos`, `agents`, `fusion`, `logs`, `usage`, `keys`, `settings`, `palette`) verifiable via Rune's `--tree`, `--snap`, `--crop`, `--script`, and `--tree-at` with `strict_keys(true)`.

[Unreleased]: https://github.com/psb-001/ultimaterouter/compare/v1.2.1...HEAD
[1.2.1]: https://github.com/psb-001/ultimaterouter/compare/v1.2.0...v1.2.1
[1.2.0]: https://github.com/psb-001/ultimaterouter/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/psb-001/ultimaterouter/compare/v1.0.1...v1.1.0
[1.0.1]: https://github.com/psb-001/ultimaterouter/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/psb-001/ultimaterouter/releases/tag/v1.0.0
