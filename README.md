<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-banner-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-banner-light.png">
  <img alt="Ultimate Router — One local Rust gateway for 574 AI providers, 22 routing strategies & 42 coding agents" src="docs/assets/hero-banner-dark.png" width="100%">
</picture>

<br />

<h3>The pure native Rust LLM routing gateway, protocol translator, and GPU-rendered studio for AI coding agents.</h3>

<p>
  <a href="#quick-start"><strong>Quick Start</strong></a> &nbsp;·&nbsp;
  <a href="#desktop-studio-tour"><strong>Screenshots</strong></a> &nbsp;·&nbsp;
  <a href="#why-ultimate-router"><strong>Why Ultimate Router</strong></a> &nbsp;·&nbsp;
  <a href="#core-capabilities"><strong>Capabilities</strong></a> &nbsp;·&nbsp;
  <a href="#system-architecture"><strong>Architecture</strong></a> &nbsp;·&nbsp;
  <a href="#cli-reference"><strong>CLI Reference</strong></a> &nbsp;·&nbsp;
  <a href="#gateway-api-surface"><strong>HTTP &amp; MCP API</strong></a> &nbsp;·&nbsp;
  <a href="#contributing"><strong>Contributing</strong></a>
</p>

<p>
  <a href="https://github.com/psb-001/ultimaterouter/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/psb-001/ultimaterouter/ci.yml?branch=main&style=flat-square&logo=githubactions&logoColor=white&label=CI" alt="CI status"></a>
  <a href="https://github.com/psb-001/ultimaterouter/actions/workflows/security.yml"><img src="https://img.shields.io/github/actions/workflow/status/psb-001/ultimaterouter/security.yml?branch=main&style=flat-square&logo=shield&logoColor=white&label=Security" alt="Security audit status"></a>
  <a href="https://github.com/psb-001/ultimaterouter/releases"><img src="https://img.shields.io/github/v/release/psb-001/ultimaterouter?style=flat-square&color=056dff&label=Release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-009966?style=flat-square" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Rust-Edition_2024-f6821f?style=flat-square&logo=rust&logoColor=white" alt="Rust Edition 2024">
  <img src="https://img.shields.io/badge/Tests-160%2F160_passing-009966?style=flat-square" alt="160/160 tests passing">
</p>

<p>
  <img src="https://img.shields.io/badge/Providers-574_(5%2C540_Models)-171717?style=flat-square" alt="574 Providers and 5,540 Models">
  <img src="https://img.shields.io/badge/Wire_Formats-14_Bidirectional-171717?style=flat-square" alt="14 Wire Formats">
  <img src="https://img.shields.io/badge/Combo_Strategies-22-056dff?style=flat-square" alt="22 Combo Strategies">
  <img src="https://img.shields.io/badge/Coding_Agents-42_(29_Auto--Patch)-171717?style=flat-square" alt="42 Coding Agents">
  <img src="https://img.shields.io/badge/Protocols-MCP_%26_A2A-f6821f?style=flat-square" alt="MCP and A2A Ready">
</p>

</div>

<br />

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/overview-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/overview-light.png">
  <img alt="Ultimate Router Native GPU Rune Desktop Studio — Overview telemetry, scenario routes, cost breakdown, and provider circuit health" src="docs/assets/screenshots/overview-dark.png" width="100%">
</picture>

<p>
  <sub>
    <strong>Native Metal GPU Rune Desktop Studio (<code>ur-desktop</code>)</strong> — Crafted with the <strong>Cloudflare Kumo</strong> 7-tier luminance design system, <strong>Emil Kowalski</strong> critically damped motion physics, zero-relayout tabular live RPS/TPS telemetry, and 10 integrated studio views. Ships alongside a zero-dependency <strong>Kumo Web Console</strong> bundled inside the gateway at <code>/ui</code>.
  </sub>
</p>

</div>

---

## Why Ultimate Router?

AI engineering workflows now span dozens of model providers, incompatible wire protocols, multi-account rate limits, extended reasoning dialects, and rapidly evolving coding agents. Three pioneering open-source projects each solved a critical slice of that puzzle: **`claude-code-router`** (scenario routing & Claude Code ergonomics), **`9router`** (massive provider & OAuth breadth), and **`OmniRoute`** (smart Mode Packs & cost/quota optimization).

**Ultimate Router** unifies and elevates all three into a single, local-first **9-crate Rust 2024 workspace** — compiling into zero-runtime-bloat native binaries (`ur` + `ur-desktop`) with sub-millisecond routing overhead, AES-256-GCM encrypted SQLite WAL persistence, and a hardware-accelerated GPU desktop studio.

| Dimension | `claude-code-router` | `9router` | `OmniRoute` | **Ultimate Router (`ur`)** |
| :--- | :--- | :--- | :--- | :--- |
| **Runtime & Quality** | Node.js / TypeScript | Node.js / Next.js | Node.js / TypeScript | **Pure Rust (Edition 2024)** · 9 crates · 0 runtime deps · `160/160` tests, 0 warnings |
| **Provider Catalog & Auth** | Custom JSON providers | Broad OAuth & API catalog | Multi-provider catalog | **574 unique providers** · **5,540 model IDs** · OAuth metadata for supported sign-in methods · **236 free-tier providers** |
| **Protocols & Thinking** | Anthropic / OpenAI / transformers | Multi-format translation | Multi-format routing | **14 bidirectional wire formats** via Canonical IR + **17 thinking output formats** + empty-stream failover |
| **Combos & Orchestration** | Scenario routing & JS hooks | Failover & round-robin | Smart routing & Mode Packs | **22 combo strategies** (incl. parallel `fusion` panel+judge, `pipeline`, `cache-optimized`, `context-relay`) + 4 account policies |
| **Fault Isolation** | Basic upstream retries | Account cooldowns | Circuit & fallback logic | **3-layer resilience**: Provider Circuit Breaker → Account Exponential/`Retry-After` Cooldown → `(account, model)` Lockout |
| **Coding Agents** | Claude Code focused | Multi-CLI wrappers | Multi-agent presets | **42 coding agents** (**29 atomic `.ur.bak` auto-patchers**, **16 ACP-capable**, **10 presets / Mode Packs**, ANSI statusline) |
| **Storage, Privacy & Context** | Plaintext JSON config | Local JSON / DB | Local SQLite | **SQLite WAL + AES-256-GCM** (`0600` `.master.key`), SHA-256 keys, **6 token savers**, **reversible streaming PII vault**, **FTS5 BM25 archive** |
| **Studio UI & CCR Migration** | Web UI · native CCR format | Web dashboard | Web dashboard | **Native Metal GPU Rune Desktop Studio** + embedded `/ui` Web Console + **1-command `ur import-ccr`** with 100% CCR parity |

---

## Desktop Studio Tour

Every studio surface in `ur-desktop` is rendered natively on the GPU via **Rune**, supports instant `0ms` page switching (`⌘1`–`⌘0`), and adapts automatically to macOS Light and Dark appearance tokens.

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/providers-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/providers-light.png">
        <img alt="574 Providers & OAuth Vault" src="docs/assets/screenshots/providers-dark.png" width="100%">
      </picture>
      <br />
      <strong>574 Providers &amp; OAuth Vault</strong><br />
      <sub>O(1)-indexed catalog across 5,540 model IDs, 236 free-tier providers, browser and device-code sign-in where supported, live upstream probes, and custom OpenAI/Anthropic nodes.</sub>
    </td>
    <td width="50%" valign="top">
      <img alt="8-Step Routing Studio & Live Route Simulator" src="docs/assets/screenshots/routing-dark.png" width="100%">
      <br />
      <strong>8-Step Routing Studio &amp; Live Simulator</strong><br />
      <sub>Visual CCR scenario routing, priority-ordered <code>Router.rules[]</code> with 9 rewrite ops and sandboxed scripts, plus zero-side-effect dry-run simulation traces.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/combos-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/combos-light.png">
        <img alt="22 Combo Strategies & Failover" src="docs/assets/screenshots/combos-dark.png" width="100%">
      </picture>
      <br />
      <strong>22 Combo Strategies &amp; Failover</strong><br />
      <sub>Build virtual models backed by weighted load balancing, EWMA latency, cost optimization, prompt-cache affinity, quota headroom, parallel Fusion panels, or multi-stage Pipelines.</sub>
    </td>
    <td width="50%" valign="top">
      <img alt="42 Coding Agents Auto-Patcher" src="docs/assets/screenshots/agents-dark.png" width="100%">
      <br />
      <strong>42 Coding Agents Auto-Patcher</strong><br />
      <sub>Detects installed CLIs, IDEs, frameworks, and 16 ACP backends; writes atomic <code>.ur.bak</code>-backed config patches for 29 agents and exports shell snippets in one click.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img alt="Multi-Model Fusion, Vision Bridge, Token Savers & PII Guardrails" src="docs/assets/screenshots/fusion-dark.png" width="100%">
      <br />
      <strong>Multi-Model Fusion, Token Savers &amp; PII Guard</strong><br />
      <sub>Configure Vision &amp; Web-Search bridges, pick from 6 fail-open token savers (<code>off</code> through <code>aggressive</code>), and toggle the reversible streaming PII redaction vault.</sub>
    </td>
    <td width="50%" valign="top">
      <img alt="Live Request Inspector & Wire Payloads" src="docs/assets/screenshots/logs-dark.png" width="100%">
      <br />
      <strong>Live Request Inspector &amp; Wire Traces</strong><br />
      <sub>Inspect real-time SSE traffic, inbound/outbound wire translations, TTFT vs. total latency, failover hops, token savings, and per-request route decision traces.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/usage-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/usage-light.png">
        <img alt="Usage, Cost & Prompt Cache Analytics" src="docs/assets/screenshots/usage-dark.png" width="100%">
      </picture>
      <br />
      <strong>Usage, Cost &amp; Prompt Cache Analytics</strong><br />
      <sub>SQLite-backed daily rollups tracking USD spend, input/output/reasoning/cache-hit ratios, and provider cost attribution with crisp tabular numerals.</sub>
    </td>
    <td width="50%" valign="top">
      <img alt="Scoped API Keys, ToolHub MCP & FTS5 Archive" src="docs/assets/screenshots/keys-dark.png" width="100%">
      <br />
      <strong>API Keys, ToolHub MCP &amp; FTS5 Archive</strong><br />
      <sub>Issue SHA-256 scoped gateway keys with RPM &amp; daily USD caps, monitor the 8-tool MCP / A2A server, and full-text search archived cross-provider turns via SQLite FTS5 BM25.</sub>
    </td>
  </tr>
</table>

<details>
<summary><strong>More Studio Views: Instant <code>⌘K</code> Command Palette &amp; Gateway Settings</strong></summary>
<br />
<table>
  <tr>
    <td width="50%" valign="top">
      <img alt="Instant 0ms ⌘K Command Palette" src="docs/assets/screenshots/palette-dark.png" width="100%">
      <br />
      <strong>Instant <code>0ms</code> <code>⌘K</code> Command Palette</strong><br />
      <sub>Zero-animation fuzzy navigation across all 10 views, gateway actions, presets, and providers with full keyboard control (<code>↑</code>/<code>↓</code>/<code>Enter</code>/<code>Esc</code>) and <code>⌘1</code>–<code>⌘0</code> direct jumps.</sub>
    </td>
    <td width="50%" valign="top">
      <img alt="Gateway Settings & Raw JSON Config" src="docs/assets/screenshots/settings-dark.png" width="100%">
      <br />
      <strong>Gateway Settings &amp; Raw JSON Config</strong><br />
      <sub>Tune loopback binding (<code>127.0.0.1:3456</code>), upstream timeouts, resilience thresholds, and inspect revision-locked SQLite configuration with automatic secret redaction.</sub>
    </td>
  </tr>
</table>
</details>

---

## Quick Start

Go from zero to live multi-provider routing in under 60 seconds.

### 1. Install Binary (macOS & Linux) or Build from Source

```sh
# Prebuilt native CLI binaries (`ur` and `ultimaterouter`) with SHA-256 checksum verification
curl -fsSL https://raw.githubusercontent.com/psb-001/ultimaterouter/main/scripts/install.sh | sh
```

> **Apple Silicon Desktop App & Windows CLI:** Download `UltimateRouter-aarch64-apple-darwin.tar.gz` (`Ultimate Router.app`) or `ultimate-router-cli-x86_64-pc-windows-msvc.zip` from [GitHub Releases](https://github.com/psb-001/ultimaterouter/releases).

Or compile the full workspace from source (requires Rust `1.85+`, Edition 2024):

```sh
git clone https://github.com/psb-001/ultimaterouter.git
cd ultimaterouter
cargo build --release
# Produces target/release/{ur,ultimaterouter,ur-desktop}
```

### 2. Import Existing Config or Auto-Discover Local Credentials

```sh
# Option A: One-command migration from claude-code-router (encrypts keys into SQLite WAL)
ur import-ccr ~/.claude-code-router/config.json
# Or try the bundled multi-provider sample config immediately:
ur import-ccr examples/ccr-sample-config.json

# Option B: Auto-discover local API key env vars + running Ollama / LM Studio servers
ur providers discover --import

# Option C: Add a provider account directly (AES-256-GCM encrypted at rest)
ur providers add anthropic --api-key "$ANTHROPIC_API_KEY"
```

### 3. Start the Gateway, Wire Your Agents & Open the Studio

```sh
# Start the background gateway daemon on http://127.0.0.1:3456 (or `ur serve` in foreground)
ur start

# Launch Claude Code pre-wired to Ultimate Router (CCR-compatible)
ur code

# Launch or atomically auto-patch any of the 42 supported coding agents (creates .ur.bak)
ur run codex
ur agents setup codex --dry-run
ur agents setup codex

# Open the embedded Kumo Web Console at http://127.0.0.1:3456/ui
ur ui --web
```

### 4. Launch the Native GPU Rune Desktop Studio

```sh
# Live mode — starts the embedded Tokio ur-gateway bridge against ~/.ultimate-router/
cargo run -p ur-desktop

# Deterministic demo preview — explore all 10 studio views instantly with seeded telemetry (no API keys needed!)
cargo run -p ur-desktop -- --scene overview
```

In the desktop app, open **Providers** to connect an account. Choose browser or device-code sign-in where offered, or enter the provider's API key. Then open **Agents**, pick a coding agent, provider, and model, and save the setup. You can reuse the same connection for other agents without signing in again.

The router checks for a live model list after connecting. Use **Refresh models** in Agents to check again. Providers without a compatible listing endpoint use catalog suggestions; unrestricted accounts also accept a model ID you enter. Explicit model allowlists are never replaced by discovery.

> **Tip:** Swap `--scene overview` for `providers`, `routing`, `combos`, `agents`, `fusion`, `logs`, `usage`, `keys`, `settings`, or `palette` — or capture deterministic Retina PNGs via `--snap out.png --theme dark --size 1440x900 --scale 2`.

---

## Core Capabilities

### Unified Model Specifiers & 17-Format Thinking Suffixes

Send a single, portable model string from **any** client — using either CCR comma syntax (`provider,model`) or 9router/OmniRoute slash syntax (`provider/model`) — and append a universal thinking directive:

```text
anthropic,claude-opus-4-6(high)               # CCR comma syntax -> 16,384 thinking budget
openrouter,anthropic/claude-sonnet-4-6(max)   # Slashed upstream model ID -> 65,536 budget
openai/o3(xhigh)                              # Slash syntax -> OpenAI reasoning_effort: "xhigh"
deepseek/deepseek-r1(16384)                   # Explicit numeric token budget
gemini/gemini-2.5-pro(auto)                   # Dynamic upstream thinking budget (-1 on Gemini)
deepseek/deepseek-r1(off)                     # Explicitly disable reasoning
combo:coding-flagship                         # Named 22-strategy Combo, Fusion, or Pipeline
```

| Thinking Suffix | Default Budget | OpenAI Effort | Translated Across All 17 Upstream Wire Formats |
| :--- | :---: | :---: | :--- |
| `(off)` / `(none)` / `(0)` | Disabled | `none` | **Anthropic Budget** (`thinking.budget_tokens`) · **Anthropic Adaptive** (`output_config.effort`) |
| `(low)` | `2,048` | `low` | **OpenAI Chat** (`reasoning_effort`) · **OpenAI Responses / Codex** (`reasoning.effort`) |
| `(medium)` | `8,192` | `medium` | **Gemini 2.5** (`thinkingBudget`) · **Gemini 3.x** (`thinkingLevel`) · **DeepSeek** (`thinking.type`) |
| `(high)` | `16,384` | `high` | **OpenRouter** (`reasoning`) · **Qwen / DashScope** (`enable_thinking`) · **GLM** (`thinking`) |
| `(xhigh)` / `(max)` / `(ultra)` | `32k` / `64k` / `100k` | `xhigh` | **MiniMax** (`reasoning_split`) · **xAI / Grok** · **Groq** (`reasoning_format: "parsed"`) |
| `(auto)` / `(<N>)` | Auto / Exact `N` | Bucketed | **Cerebras** · **SiliconFlow / Fireworks / Together** · **Volcengine / Moonshot** · **Ollama** (`think`) |

---

### 22 Combo Strategies & 4 Multi-Account Policies

Compose virtual models (`ur combos create`) that route across providers, regions, and credentials — paired with **4 per-provider multi-account policies** (`fill-first`, `sticky-round-robin`, `weighted`, `least-used`) enforcing per-account RPM, TPM, and daily USD limits.

| Group | Strategies |
| :--- | :--- |
| **Failover & Priority** | `priority` · `fallback` · `lkgp` *(Last Known Good Provider)* |
| **Load Balancing** | `round-robin` *(with `sticky_limit`)* · `weighted` · `p2c` *(Power of Two Choices)* · `random` · `strict-random` · `least-used` |
| **Intelligent, Quota & Cache** | `cost-optimized` · `latency` *(EWMA)* · `auto` *(multi-factor)* · `reset-aware` · `reset-window` · `expiry-first` · `headroom` · `quota-weighted` · `context-optimized` · `cache-optimized` *(FNV-1a prompt/session affinity)* · `context-relay` *(long-context spillover)* |
| **Multi-Model Orchestration** | `fusion` *(parallel `join_all` panel fan-out synthesized by a Judge model)* · `pipeline` *(sequential multi-stage draft → refine → review chaining)* |

---

### 3-Layer Fault-Isolation Resilience

Faults are isolated across three orthogonal scopes in `ur-routing::ResilienceTracker` so a single deprecated model or rate-limited API key never degrades healthy traffic:

1. **Layer 1 — Provider Circuit Breaker (`provider_id`):** Tracks a rolling 100-outcome / 300s window and EWMA latency ($\alpha = 0.25$) through `Closed → Degraded → Open → HalfOpen`, rejecting broken upstreams for `60s` before sending a single recovery probe.
2. **Layer 2 — Per-Account Cooldown (`account_id`):** Reacts to HTTP `429` / `401` / `403` and quota exhaustion with exponential backoff (`5s`..`300s`), immediately honoring upstream `Retry-After` and `x-ratelimit-reset` headers.
3. **Layer 3 — Per-Model Lockout (`(account_id, model)`):** Isolates HTTP `400` / `404` or model-restricted errors with a `300s` TTL while keeping sibling models on the exact same credential 100% healthy.

Paired with **empty-stream failover** (transparently switching to the next candidate if an upstream closes cleanly with zero output) and protocol-native **`sse-terminal` error frames** so streaming clients never hang.

---

### Reversible PII Redaction Vault & 6 Fail-Open Token Savers

- **6 Fail-Open Token Savers** (`ur-translators`): Compress prompts and verbose tool output before upstream dispatch while strictly preserving `tool_use` / `tool_result` pairing:
  - `off` *(verbatim)* · `lite` *(whitespace & duplicate system paragraph dedup)* · `rtk` *(ANSI & CLI test/build log noise cleanup)* · `caveman` *(concise guidance + head/tail tool truncation)* · `ccr-trim` *(sliding-window middle-turn trimming preserving anchor + recent turns)* · `aggressive` *(combined RTK + truncation + sliding-window trim)*.
- **Opt-In Reversible PII Redaction Vault (`PiiVault`):** Automatically scrubs API keys/secrets (`<PII_SECRET_N>`), emails (`<PII_EMAIL_N>`), SSNs (`<PII_SSN_N>`), Luhn-valid credit cards (`<PII_CC_N>`), and RFC 1918 private IPs (`<PII_IP_N>`) before egress, then restores original values across arbitrary SSE chunk boundaries with a streaming lookahead buffer.
- **Local-First Cryptography:** All credentials in `~/.ultimate-router/ultimate-router.db` are encrypted at rest with **AES-256-GCM** (`enc:v1:` envelopes, random 96-bit nonces) backed by an atomically created `0600` 256-bit `~/.ultimate-router/.master.key`. Client API keys are stored only as SHA-256 hashes and verified in constant time.

---

### ToolHub MCP & Agent-to-Agent (A2A)

Ultimate Router ships with a built-in **Model Context Protocol (`2024-11-05`)** server over **Streamable HTTP** (`POST /mcp`), **SSE** (`GET /mcp/sse`), and local **`stdio`** (`ur mcp`), plus **A2A v0.2.0** discovery (`GET /.well-known/agent.json`) and RPC (`POST /a2a`):

- **8 Built-In MCP Tools:** `ur_status` · `ur_search_providers` · `ur_list_models` · `ur_simulate_route` · `ur_search_context_archive` · `ur_list_agents` · `ur_usage_summary` · `ur_health_check`
- **4 Read-Only JSON Resources:** `ur://status` · `ur://config` *(secret-redacted)* · `ur://providers` · `ur://usage`

Connect Claude Desktop, Cursor, Windsurf, or any MCP host via stdio:

```json
{
  "mcpServers": {
    "ultimate-router": {
      "command": "ur",
      "args": ["mcp"]
    }
  }
}
```

---

### 100% `claude-code-router` (CCR) Compatibility

Switching from `claude-code-router` requires zero workflow rewrites:

- **One-Command Migration:** `ur import-ccr ~/.claude-code-router/config.json` imports v1/v2/v3 configs, preserves `${ENV_VAR}` and `${VAR:-default}` interpolation, converts `Providers` and `transformer` chains, and encrypts secrets into SQLite WAL.
- **Exact Scenario Precedence:** `webSearch` > `image` > `longContext` (`>= threshold`) > `think` > `background` > `default`.
- **Inline Subagent Tags:** Extracts and strips `<CCR-SUBAGENT-MODEL>` and `<UR-SUBAGENT-MODEL>` directives before upstream dispatch.
- **Programmable Routing Hooks:** Supports legacy `CUSTOM_ROUTER_PATH` JavaScript routers (fail-open `1,500ms` timeout) alongside pure-Rust, zero-`unsafe` sandboxed `Router.rules[]` scripts (10 CCR v3 operators + 9 `RewriteOp`s).
- **Anthropic Fidelity Bridges:** 4-breakpoint `cache_control` anchoring, reasoning coalescing with a 4,096-entry SHA-256 `ThinkingSignatureCache`, tool-result image hoisting for non-Anthropic upstreams, CCR response-model stamping, and a native Claude Code ANSI statusline (`ur statusline`).

---

## System Architecture

```mermaid
flowchart LR
    subgraph Clients["Coding Agents & Clients"]
        CC["Claude Code · Codex · Gemini CLI"]
        IDE["OpenCode · Cursor · Cline · Aider (42 Agents)"]
        SDK["Anthropic · OpenAI · Gemini · Ollama SDKs"]
    end

    subgraph Gateway["ur-gateway (127.0.0.1:3456)"]
        Auth["Auth & API Key Policy"]
        IR["Canonical IR (14 Wire Formats)"]
        Pipe["Token Savers (6) & PII Vault"]
        Route["ur-routing (8-Step Engine · 22 Combos)"]
        Exec["Executor (Single · Fusion · Pipeline)"]
        Res["3-Layer Resilience & 17-Format Thinking"]
        MCP["ToolHub MCP (8 Tools) & A2A"]
    end

    subgraph Data["Local-First State & Catalog"]
        Prov["ur-providers (574 Providers · 5,540 Models · OAuth metadata)"]
        DB["ur-storage (SQLite WAL · AES-256-GCM · FTS5)"]
    end

    subgraph Interfaces["Control Surfaces"]
        Desktop["ur-desktop (Native GPU Rune Studio)"]
        Web["Kumo Web Console (/ui)"]
        CLI["ur CLI & Statusline"]
    end

    CC --> Auth
    IDE --> Auth
    SDK --> Auth
    Auth --> IR --> Pipe --> Route --> Exec --> Res
    Route -.-> Prov
    Exec --> DB
    Res -.->|"Upstream HTTPS / SSE / NDJSON"| Prov
    Desktop <-->|"Embedded Tokio + Live SSE"| Gateway
    Web <-->|"REST + /api/v1/events"| Gateway
    CLI <-->|"Daemon + Stdio MCP"| Gateway
    MCP <--> DB
```

### 9-Crate Rust 2024 Workspace

Strict unidirectional layering separates protocol codecs, routing algorithms, cryptography, HTTP runtime, CLI orchestration, and GPU rendering. See **[`ARCHITECTURE.md`](ARCHITECTURE.md)** for the full engineering guide (10-stage request pipeline, 8-step routing precedence, resilience state machine, SQLite schema, and headless Rune verification).

| Crate | Path | Responsibility |
| :--- | :--- | :--- |
| **`ur-core`** | [`crates/ur-core`](crates/ur-core) | Canonical IR, 14 `WireFormat`s, `UltimateConfig` + `${ENV}` interpolation, CCR v1/v2/v3 importer, thinking suffix parser, token estimator, pricing table, and telemetry events. |
| **`ur-providers`** | [`crates/ur-providers`](crates/ur-providers) | Embedded O(1) catalog of **574 providers & 5,540 models**, OAuth PKCE/device-code helpers, dynamic custom nodes, live upstream health prober, and local env/Ollama/LM Studio discovery. |
| **`ur-storage`** | [`crates/ur-storage`](crates/ur-storage) | Embedded SQLite WAL persistence, idempotent migrations, **AES-256-GCM** `SecretCipher`, SHA-256 client API keys, optimistic config revision locking, daily usage rollups, and **FTS5 BM25 Context Archive**. |
| **`ur-translators`** | [`crates/ur-translators`](crates/ur-translators) | Bidirectional codecs for 14 wire formats, stateful `SseStreamTranslator` (SSE/NDJSON + `sse-terminal`), **17-format thinking emitter**, CCR bridges (`ThinkingSignatureCache`, 4-marker `cache_control`, image hoisting), **6 token savers**, and streaming `PiiVault`. |
| **`ur-routing`** | [`crates/ur-routing`](crates/ur-routing) | 8-step explainable `RoutingEngine` with zero-side-effect `simulate()`, `Router.rules[]` + sandboxed script engine + `CUSTOM_ROUTER_PATH` bridge, **22 `ComboStrategy` resolvers**, 4 account policies, and 3-layer `ResilienceTracker`. |
| **`ur-agents`** | [`crates/ur-agents`](crates/ur-agents) | Catalog of **42 coding agents** & **16 ACP backends**, local installation scanner, **29 atomic `.ur.bak` auto-patchers**, **10 presets / Mode Packs**, and Claude Code ANSI statusline renderer. |
| **`ur-gateway`** | [`crates/ur-gateway`](crates/ur-gateway) | Axum HTTP/SSE gateway (`127.0.0.1:3456`, 50 MiB limit), Single/Fusion/Pipeline executor with proactive OAuth refresh & empty-stream failover, ToolHub MCP & A2A, `/api/v1/*` REST + live SSE, and embedded Kumo Web Console (`/ui`). |
| **`ur-cli`** | [`crates/ur-cli`](crates/ur-cli) | Native `ur` & `ultimaterouter` binaries: daemon control, UI & agent launchers, provider/OAuth/discovery management, combos, rules, route simulator, CCR importer, keys, logs, usage, statusline, and stdio MCP. |
| **`ur-desktop`** | [`crates/ur-desktop`](crates/ur-desktop) | Native GPU-rendered **Rune** desktop studio with 10 studio views, Cloudflare Kumo tokens, Emil Kowalski motion craft, embedded Tokio gateway bridge, and deterministic headless `--snap` / `--tree` verification. |

---

## CLI Reference

Both `ur` and `ultimaterouter` expose the full command suite (verified from [`crates/ur-cli/src/commands.rs`](crates/ur-cli/src/commands.rs)):

| Category | Command | Description |
| :--- | :--- | :--- |
| **Daemon & UI** | `ur start [--host H] [--port P] [--foreground]` | Start the background gateway daemon (default `127.0.0.1:3456`). |
| | `ur stop` · `ur restart` · `ur status [--json]` | Stop, restart, or inspect live daemon health, circuits, and spend. |
| | `ur serve [--host H] [--port P]` *(alias: `web`)* | Run gateway in the foreground (ideal for Docker / systemd / debugging). |
| | `ur ui [--web]` | Launch `ur-desktop` GPU Studio, or open the embedded Kumo `/ui` console in your browser. |
| **Coding Agents** | `ur code [--profile P] [--model M] [-- <args>...]` | Ensure gateway is running and launch Claude Code wired to Ultimate Router. |
| | `ur run <agent> [--profile P] [--model M] [-- <args>...]` | Launch any of the 42 supported coding agents (`codex`, `opencode`, `aider`, `gemini-cli`, ...). |
| | `ur agents list [--installed] [--category C]` · `ur agents detect` | Inspect all 42 supported agents and scan which local tools point at Ultimate Router. |
| | `ur agents setup <agent> [--dry-run] [--model M]` | Atomically auto-patch an agent's config file (with `.ur.bak` backup) or print setup instructions. |
| | `ur agents env <agent> [--model M]` | Print POSIX shell `export` lines (`eval "$(ur agents env claude-code)"`). |
| **Providers & Auth** | `ur providers list [--category C] [--free] [--configured]` | Browse the 574-provider catalog or filter configured accounts. |
| | `ur providers search <query>` · `ur providers info <id>` | Search providers/models or inspect wire format, OAuth metadata, and capabilities. |
| | `ur providers add <id> [--api-key K] [--base-url U] [--models M]` | Store an AES-256-GCM encrypted provider account or custom OpenAI/Anthropic node. |
| | `ur providers oauth <id> [--device] [--poll]` | Print a PKCE authorization URL or start device-code sign-in; `--poll` completes and saves a compatible device-code account. For browser sign-in that saves the account, use the desktop Providers screen. |
| | `ur providers discover [--import] [--no-probe]` | Detect local API key env vars and running Ollama / LM Studio instances. |
| | `ur providers test <account_id>` · `ur providers remove <id>` | Probe live upstream connectivity & model discovery, or remove an account. |
| **Routing & Combos** | `ur models list [--provider P] [--search S]` · `ur models scenarios` | Browse 5,540 model IDs and inspect CCR automatic scenario assignments. |
| | `ur models route <scenario> <target>` | Assign `default`, `background`, `think`, `long-context`, `web-search`, or `image` targets. |
| | `ur combos list` · `create <name> --strategy S --targets T [--judge J]` | Manage multi-target combos across all 22 strategies (`delete <name_or_id>` to remove). |
| | `ur rules list` · `add <name> --prefix P --target T [--priority N]` | Manage priority-ordered routing rules (`delete <id>` to remove). |
| | `ur rules simulate <model> [--tokens N] [--images] [--tools] [--thinking]` | Dry-run the 8-step routing engine with zero side effects and print the full `RouteTrace`. |
| | `ur preset list` · `ur preset apply <preset_id>` *(alias: `presets`)* | Apply any of the 10 built-in presets & OmniRoute 16-factor Mode Packs. |
| **Migration & Ops** | `ur import-ccr [path]` | Import a legacy `claude-code-router` `config.json` into encrypted SQLite storage. |
| | `ur keys list` · `create <name> [--rpm N] [--budget USD]` · `revoke <id>` | Issue, inspect, and revoke scoped SHA-256 gateway client API keys. |
| | `ur logs [--limit N] [--provider P] [--json]` · `ur usage [--days N]` | Inspect persisted inference logs, latencies, token volumes, and USD costs. |
| | `ur statusline [--plain]` · `ur mcp` | Render the Claude Code ANSI statusline hook, or start the stdio MCP ToolHub server. |

---

## Gateway API Surface

Default listen address: **`http://127.0.0.1:3456`** (loopback-only by default; configurable via `~/.ultimate-router/config.json` or `ULTIMATE_ROUTER_HOME`).

| Surface | Endpoints |
| :--- | :--- |
| **Anthropic Messages** | `POST /v1/messages` · `POST /messages` · `POST /v1/messages/count_tokens` |
| **OpenAI Chat & Responses** | `POST /v1/chat/completions` · `POST /chat/completions` · `POST /v1/completions` · `POST /v1/responses` · `GET /v1/models` |
| **Google Gemini** | `POST /v1beta/models/{model}:{action}` · `POST /v1/models/{model}:{action}` |
| **Ollama** | `POST /api/chat` · `POST /v1/api/chat` · `GET /api/tags` |
| **Specialty Pass-Through** | `POST /v1/embeddings` · `POST /v1/images/generations` · `POST /v1/audio/speech` · `POST /v1/audio/transcriptions` · `POST /v1/rerank` · `POST /v1/search` |
| **ToolHub MCP & A2A** | `POST /mcp` · `GET /mcp/sse` · `GET /.well-known/agent.json` · `POST /a2a` |
| **Web Console & Management** | `GET /ui` · `GET /health` · `GET /api/v1/status` · `GET /api/v1/events` *(live SSE)* · `/api/v1/{providers,config,routing,combos,profiles,presets,agents,logs,usage,keys,archive,circuits}` |

---

## Contributing

Contributions — from new provider definitions and coding-agent patchers to protocol codecs, routing strategies, and Rune desktop polish — are warmly welcomed!

- **[`ARCHITECTURE.md`](ARCHITECTURE.md)** — Deep-dive engineering guide covering protocols, routing precedence, resilience, SQLite encryption, and Rune headless verification (`--snap` / `--tree`).
- **[`CONTRIBUTING.md`](CONTRIBUTING.md)** — Workspace setup, formatting (`cargo fmt`), lints (`cargo clippy -- -D warnings`), test expectations, and PR guidelines.
- **[`SECURITY.md`](SECURITY.md)** — Private vulnerability reporting via GitHub Security Advisories and local-first cryptographic guarantees.
- **[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)** — Community standards for respectful collaboration.
- **[`CHANGELOG.md`](CHANGELOG.md)** — Versioned release history.
- **[`examples/ccr-sample-config.json`](examples/ccr-sample-config.json)** — Ready-to-import legacy CCR configuration for testing `ur import-ccr`.
- **[`scripts/install.sh`](scripts/install.sh)** & **[`scripts/package-macos-app.sh`](scripts/package-macos-app.sh)** — Cross-platform CLI installer and macOS `.app` packager.

```sh
# Run the full test suite, formatting check, and strict Clippy lints locally
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## Acknowledgments

Ultimate Router stands on the shoulders of extraordinary open-source projects and craftspeople:

- **[`musistudio/claude-code-router`](https://github.com/musistudio/claude-code-router)** — For pioneering Claude Code scenario routing, `<CCR-SUBAGENT-MODEL>` inline directives, transformer chains, and developer-first CLI ergonomics.
- **[`decolua/9router`](https://github.com/decolua/9router)** — For inspiring the expansive multi-provider and OAuth catalog, combo failover architecture, and broad coding-agent ecosystem.
- **[`cheaper-inference/OmniRoute`](https://github.com/cheaper-inference/OmniRoute)** — For advancing local-first AI routing with 16-factor Mode Packs and quota/cache-aware strategy design.
- **[`anomalyco/rune`](https://github.com/anomalyco/rune)** — For the hardware-accelerated native Rust GPU UI framework and deterministic headless `--snap` / `--tree` verification harness powering `ur-desktop`.
- **[`cloudflare/kumo`](https://github.com/cloudflare/kumo)** — For the 7-tier luminance surface hierarchy, split Cobalt/Orange visual identity, and accessible design token architecture.
- **[`emilkowalski/skills`](https://github.com/emilkowalski/skills)** — For the critically damped spring physics, concentric corner geometry, and tactile micro-interaction standards that make `ur-desktop` and `/ui` feel effortless.

---

## License

Released under the **[MIT License](LICENSE)** — Copyright © 2026 Prathamesh Bhujbal and Ultimate Router Contributors. See the [provider icon credits](crates/ur-providers/data/PROVIDER-ICONS.md) for bundled marks.

<br />

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-wordmark-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/logo-wordmark-light.svg">
    <img alt="Ultimate Router" src="docs/assets/logo-wordmark-dark.svg" width="180">
  </picture>
</div>
