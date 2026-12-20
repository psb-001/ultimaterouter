# Contributing to Ultimate Router

Thank you for your interest in contributing to **Ultimate Router**! Whether you are adding a new AI provider, integrating a coding agent, fixing a protocol edge case, refining the Rune GPU studio or Kumo Web Console, or improving documentation, every contribution helps make local-first AI routing faster, safer, and more reliable.

Please review our [Code of Conduct](CODE_OF_CONDUCT.md) before participating, and see [SECURITY.md](SECURITY.md) for private security vulnerability reporting.

---

## Table of Contents

1. [Workspace Architecture (9 Crates)](#1-workspace-architecture-9-crates)
2. [Prerequisites](#2-prerequisites)
3. [Development Commands & Verification](#3-development-commands--verification)
4. [Adding a New AI Provider](#4-adding-a-new-ai-provider)
5. [Adding a New Coding Agent](#5-adding-a-new-coding-agent)
6. [UI & Motion Design Guidelines (Kumo + Emil Kowalski)](#6-ui--motion-design-guidelines-kumo--emil-kowalski)
7. [Conventional Commits & Pull Request Checklist](#7-conventional-commits--pull-request-checklist)

---

## 1. Workspace Architecture (9 Crates)

Ultimate Router is a strict 9-crate Rust workspace (`edition = "2024"`, `resolver = "3"`) with clean, unidirectional dependency layers. Keep domain logic decoupled from HTTP transport (`ur-gateway`), CLI orchestration (`ur-cli`), and GPU rendering (`ur-desktop`).

| Layer | Crate | Path | Responsibility |
| :---: | :--- | :--- | :--- |
| **0** | **`ur-core`** | `crates/ur-core` | Canonical IR (`CanonicalRequest`, `CanonicalResponse`, `CanonicalStreamEvent`), 14 `WireFormat`s, `UltimateConfig` + `${ENV}` interpolation + CCR v1/v2/v3 importer, thinking suffix parser, token/image estimator, model pricing table, and telemetry/event types. |
| **1** | **`ur-providers`** | `crates/ur-providers` | Embedded O(1)-indexed catalog of 574 providers & 5,540 models (`data/providers_catalog.json`), dynamic custom nodes, RFC 7636 PKCE & RFC 8628 Device Code OAuth flows, upstream URL/header builder, live health tester, and opt-in local env/Ollama/LM Studio discovery. |
| **1** | **`ur-storage`** | `crates/ur-storage` | Embedded SQLite WAL persistence, idempotent migrations, AES-256-GCM encryption at rest (`SecretCipher`, `enc:v1:`, `0600` `.master.key`), SHA-256 client API keys, optimistic config revision locking, daily usage rollups, and FTS5 BM25 Context Archive. |
| **1** | **`ur-translators`** | `crates/ur-translators` | Bidirectional inbound/outbound codecs across 14 wire formats, stateful `SseStreamTranslator` (SSE/NDJSON + `sse-terminal`), 17-format unified thinking emitter, CCR/9router compatibility bridges (`ThinkingSignatureCache`, 4-marker `cache_control`, image hoisting), 6 fail-open token savers, and reversible `PiiVault`. |
| **2** | **`ur-routing`** | `crates/ur-routing` | 8-step `RoutingEngine` + zero-side-effect simulator, composable `Router.rules[]` (10 operators, 9 `RewriteOp`s, sandboxed expression script evaluator, `CUSTOM_ROUTER_PATH` JS bridge), 22 `ComboStrategy` resolvers (`Single` / `Fusion` / `Pipeline`), 4 multi-account policies, and 3-layer `ResilienceTracker`. |
| **2** | **`ur-agents`** | `crates/ur-agents` | Catalog of 42 coding agents & ACP backends (`src/catalog.rs`), local binary/config detection, 29 atomic `.ur.bak`-backed JSON/TOML/YAML auto-patchers (`src/patcher.rs`), 10 built-in presets / 16-factor Mode Packs, and Claude Code ANSI statusline renderer. |
| **3** | **`ur-gateway`** | `crates/ur-gateway` | Production Axum HTTP/SSE server: inbound inference endpoints, Single/Fusion/Pipeline executor with proactive OAuth refresh & empty-stream failover, ToolHub MCP (8 tools, 4 resources) & A2A endpoints, `/api/v1/*` management REST + SSE bus, and embedded Kumo Web Console (`assets/console.html` -> `/ui`). |
| **4** | **`ur-cli`** | `crates/ur-cli` | Native `ur` / `ultimaterouter` CLI binary: daemon lifecycle (`start`/`stop`/`restart`/`serve`/`status`), agent launchers (`code`/`run`), `agents setup`, `import-ccr`, provider/model/rule/combo/key management, route simulation, statusline hook, and MCP stdio server. |
| **4** | **`ur-desktop`** | `crates/ur-desktop` | Native GPU-rendered **Rune** desktop studio (`ur-desktop`) with 10 views, Cloudflare Kumo design tokens, Emil Kowalski motion/craft kit, embedded Tokio gateway bridge, and 11 deterministic headless `--snap`/`--tree` verification scenes. |

For an in-depth walkthrough of request lifecycles, state machines, and storage internals, read [ARCHITECTURE.md](ARCHITECTURE.md).

---

## 2. Prerequisites

- **Rust toolchain**: Stable Rust **`1.85+`** (Edition 2024, Cargo `resolver = "3"`) with `rustfmt` and `clippy`:
  ```bash
  rustup toolchain install stable
  rustup component add rustfmt clippy
  ```
- **GPU backend for `ur-desktop`**:
  - **macOS**: Apple Silicon or Intel Mac with Metal support (Xcode Command Line Tools installed via `xcode-select --install`).
  - **Linux / Windows**: A `wgpu`-compatible Vulkan or DX12 adapter (headless `--tree` layout verification runs without a GPU).
- **Node.js (optional, `>= 18`)**: Required only when running/testing external `CUSTOM_ROUTER_PATH` JavaScript router hooks in `ur-routing` or syntax-checking scripts inside the embedded Web Console (`crates/ur-gateway/assets/console.html`).

---

## 3. Development Commands & Verification

Run these quality gates locally before opening a pull request — CI enforces zero warnings across the entire workspace.

### Formatting, Linting & Tests

```bash
# Format the entire workspace
cargo fmt --all

# Verify formatting without modifying files (CI check)
cargo fmt --all -- --check

# Run Clippy across all 9 crates, binaries, examples, and tests with warnings denied
cargo clippy --workspace --all-targets -- -D warnings

# Run the complete workspace test suite with compiler warnings denied
RUSTFLAGS="-D warnings" cargo test --workspace
```

Targeted crate test runs while iterating:

```bash
cargo test -p ur-providers
cargo test -p ur-translators
cargo test -p ur-routing
cargo test -p ur-agents
cargo test -p ur-gateway
cargo test -p ur-desktop
```

### Running the Gateway & Web Console

```bash
# Run the gateway in the foreground on http://127.0.0.1:3456 (Web Console at /ui)
cargo run -p ur-cli -- serve

# Dry-run the 8-step routing engine without mutating state
cargo run -p ur-cli -- rules simulate "anthropic,claude-opus-4-6(high)"
```

### Running the Native Rune Desktop Studio (`ur-desktop`)

```bash
# Launch the live studio with the embedded Tokio ur-gateway bridge
cargo run -p ur-desktop

# Launch interactively in a deterministic demo-seeded studio view (AppState::demo_seeded)
cargo run -p ur-desktop -- --scene overview
```

Available deterministic `--scene` presets: `default`, `overview`, `providers`, `routing`, `combos`, `agents`, `fusion`, `logs`, `usage`, `keys`, `settings`, and `palette`.

### Headless Rune Visual & Structural Verification (`--tree` & `--snap`)

Every UI change in `ur-desktop` should be verified in both **Light** and **Dark** themes using Rune's deterministic offscreen tooling (no window server required):

```bash
# 1. Fast GPU-free widget & layout hierarchy dump (checks text, bounds, clipping, unique keys)
cargo run -p ur-desktop -- --scene overview --tree /tmp/ur-overview-tree.json --size 1440x900

# 2. Pixel-accurate offscreen GPU PNG snapshots at 2x Retina scale (Light & Dark)
cargo run -p ur-desktop -- --scene overview --snap /tmp/ur-overview-light.png --theme light --size 1440x900 --scale 2
cargo run -p ur-desktop -- --scene overview --snap /tmp/ur-overview-dark.png  --theme dark  --size 1440x900 --scale 2

# 3. Verify another studio view or crop tightly to a keyed component
cargo run -p ur-desktop -- --scene providers --snap /tmp/ur-providers-dark.png --theme dark --size 1440x900 --scale 2
cargo run -p ur-desktop -- --scene overview --crop kpi-throughput --snap /tmp/ur-kpi.png --scale 2

# 4. Replay a scripted interaction sequence and sample layout trees at virtual timestamps
cargo run -p ur-desktop -- --scene overview --script flow.json --tree /tmp/ur-flow.json --tree-at 0.0,0.25 --snap /tmp/ur-flow.png
```

---

## 4. Adding a New AI Provider

Built-in providers live in [`crates/ur-providers/data/providers_catalog.json`](crates/ur-providers/data/providers_catalog.json) and are compiled into an O(1)-indexed `ProviderRegistry` (`crates/ur-providers/src/catalog.rs`).

### Step 1: Check for Existing Entries & Aliases

Search the catalog first to ensure the provider (or alias) does not already exist:

```bash
cargo run -p ur-cli -- providers search "<provider-name>"
```

### Step 2: Add an 18-Field `ProviderSpec` Entry

Insert your provider in **alphabetical order by `id`** (kebab-case) inside `crates/ur-providers/data/providers_catalog.json`:

```json
{
  "id": "acme-ai",
  "name": "Acme AI",
  "aliases": ["acme"],
  "category": "api-key",
  "auth_kind": "bearer",
  "wire_format": "openai-chat",
  "base_url": "https://api.acme.ai/v1/chat/completions",
  "models_url": "https://api.acme.ai/v1/models",
  "default_models": [
    "acme-coder-v2",
    "acme-reasoner-v1"
  ],
  "capabilities": [
    "chat",
    "streaming",
    "tools",
    "json-mode"
  ],
  "auth_header": "Authorization",
  "extra_headers": {},
  "oauth": null,
  "icon_slug": "acme-ai",
  "website": "https://acme.ai",
  "sources": ["community"],
  "free_tier": false,
  "description": "Get an API key from your Acme AI developer dashboard."
}
```

#### Allowed Enum Values (Defined in `crates/ur-core/src/protocol.rs`)

- **`category`**: `oauth`, `free`, `free-tier`, `api-key`, `web-cookie`, `local`, `search`, `audio`, `image`, `video`, `embedding`, `cloud-agent`, `upstream-proxy`, `custom`, `system`
- **`auth_kind`**: `api-key`, `bearer`, `x-api-key`, `oauth-pkce`, `oauth-device-code`, `web-cookie`, `aws-sig-v4`, `google-adc`, `no-auth`, `custom-header`
- **`wire_format`**: `openai-chat`, `openai-responses`, `anthropic-messages`, `gemini`, `gemini-cli`, `vertex`, `ollama`, `codex`, `antigravity`, `kiro`, `cursor`, `clova`, `web-session`, `custom-json`
- **`capabilities`**: `chat`, `streaming`, `tools`, `vision`, `reasoning`, `json-mode`, `prompt-caching`, `long-context`, `web-search`, `embeddings`, `image-gen`, `audio-tts`, `audio-stt`, `video-gen`, `rerank`, `code-execution`, `computer-use`
- **`oauth`** *(when `auth_kind` is `oauth-pkce` or `oauth-device-code`)*:
  ```json
  {
    "auth_url": "https://auth.example.com/oauth/authorize",
    "token_url": "https://auth.example.com/oauth/token",
    "device_url": null,
    "client_id": "public-client-id",
    "scopes": ["openid", "profile"],
    "callback_port": 1455
  }
  ```

### Step 3: Update Tests & Verify

1. If the provider requires special thinking parameters or header semantics, inspect `crates/ur-translators/src/outbound.rs` (`detect_thinking_format`) and `crates/ur-providers/src/headers.rs`.
2. Update the exact catalog counts (`reg.len()`, `models.len()`, and `oauths.len()` if applicable) and add a lookup assertion in [`crates/ur-providers/src/tests.rs`](crates/ur-providers/src/tests.rs).
3. Run:
   ```bash
   RUSTFLAGS="-D warnings" cargo test -p ur-providers
   ```

---

## 5. Adding a New Coding Agent

Coding agents, IDE extensions, frameworks, and ACP backends are defined in [`crates/ur-agents/src/catalog.rs`](crates/ur-agents/src/catalog.rs).

### Step 1: Add an `AgentSpec` Entry to `build_catalog()`

Append your new `AgentSpec` to `build_catalog()` in `crates/ur-agents/src/catalog.rs` and increment `pub const AGENT_COUNT`:

```rust
AgentSpec {
    id: "my-agent",
    name: "My Coding Agent",
    category: AgentCategory::CliCoder, // CliCoder | IdeExtension | DesktopIde | AgentFramework | CloudAgent | AcpBackend
    description: "Short one-line description of the agent and how it connects to Ultimate Router.",
    binary_names: vec!["my-agent"],
    preferred_wire_format: WireFormat::OpenAiChat,
    config_path_template: Some("~/.my-agent/config.json"),
    env_vars: vec![
        ("OPENAI_BASE_URL", "{openai_base_url}"),
        ("OPENAI_API_KEY", "{api_key}"),
    ],
    supports_auto_patch: true,
    supports_acp: false,
    launch_command: Some("my-agent"),
    setup_instructions: "Run `ur agents setup my-agent` to configure ~/.my-agent/config.json.",
    sources: vec!["community"],
},
```

Supported placeholders in `env_vars`:
- `{base_url}` — Gateway root URL without trailing slash (e.g. `http://127.0.0.1:3456`)
- `{anthropic_base_url}` — Anthropic Messages base URL (`{base_url}`)
- `{openai_base_url}` — OpenAI-compatible base URL (`{base_url}/v1`)
- `{gemini_base_url}` — Google Gemini v1beta base URL (`{base_url}/v1beta`)
- `{api_key}` — Gateway client API key
- `{model}` — Selected model or routing target (injected only when an explicit `--model` override is passed)

### Step 2: Optional Shorthand Aliases

If users commonly refer to the agent by a shorter alias, add it to `find_agent()` in `crates/ur-agents/src/catalog.rs`.

### Step 3: Wire Atomic Auto-Patching (If `supports_auto_patch: true`)

In [`crates/ur-agents/src/patcher.rs`](crates/ur-agents/src/patcher.rs):
1. Add a match arm for your `spec.id` inside `render_patched_config(...)`.
2. Write a pure helper (e.g., `patch_my_agent_json` / TOML / YAML) that preserves unrelated user settings in existing config files. `apply_agent_config_in_home` automatically handles `--dry-run`, `.ur.bak` backup creation, atomic writes, and rollback.

### Step 4: Add Unit Tests & Verify

Add detection, snippet, dry-run, apply, `.ur.bak` backup, and rollback tests in `crates/ur-agents/src/lib.rs`, then run:

```bash
RUSTFLAGS="-D warnings" cargo test -p ur-agents
```

---

## 6. UI & Motion Design Guidelines (Kumo + Emil Kowalski)

Both `ur-desktop` (`crates/ur-desktop/src/theme.rs`, `components.rs`) and the embedded Kumo Web Console (`crates/ur-gateway/assets/console.html`) share one strict visual and motion specification. UI pull requests are reviewed against these standards:

### Cloudflare Kumo Visual System

- **7-Tier Luminance Surface Hierarchy**: Use semantic Kumo surface tokens (`canvas`, `elevated`, `recessed`, `base`, `control`, `overlay`, `contrast`) rather than hard-coded hex colors.
- **Split Brand Identity**:
  - **Cobalt Blue (`#056dff` light / `#045ede` dark)** is reserved for primary interactive actions, active indicators, links, and focus borders.
  - **Cloudflare Orange (`#f6821f`)** is reserved exclusively for the Ultimate Router geometric emblem and brand wordmark — never use it on generic buttons or badges.
- **Typography & Tabular Numerals**:
  - Fonts: `InterVariable` (`Inter`) for UI and `IBM Plex Mono` for endpoints, model IDs, keys, and logs.
  - **Strict weight cap**: Use only weights **`400`**, **`500`**, and **`600`** — **never `700`**.
  - Wrap all dynamic counters, latencies, token counts, costs, percentages, and timestamps in `tabular(...)` (`font-variant-numeric: tabular-nums` / `'tnum' 1`) so live telemetry never jitters horizontally.
- **Concentric Geometry**: Nested containers (`LayerCard`) must compute inner radii with `motion::concentric_radius(outer, padding) = max(outer - padding, 0.0)` (e.g., `12px` outer tray, `4px` padding, `8px` inner card).
- **Strict Unique Keys**: `ur-desktop` runs with `strict_keys(true)`; every interactive element must have a stable, unique key across the entire frame (`rt.duplicate_keys().is_empty()`).

### Emil Kowalski Motion Discipline

- **Critically damped springs (`bounce: 0.0`)**: Use `SNAP` (`0.18s`), `SETTLE` (`0.24s`), or `GLIDE` (`0.32s`). Avoid bouncy/wobbly UI motion.
- **Faster exits than entrances**: Pair entrances with snappier exits (`SNAP_EXIT` `0.14s`, `SETTLE_EXIT` `0.18s`, `GLIDE_EXIT` `0.24s`).
- **Never use `ease-in` for UI transitions**: Use `EASE_OUT (0.23, 1.0, 0.32, 1.0)`, `EASE_IN_OUT (0.77, 0.0, 0.175, 1.0)`, or `EASE_DRAWER (0.32, 0.72, 0.0, 1.0)`.
- **Tactile micro-interactions**: Button press scale is `PRESS_SCALE = 0.97`. Hover-in is instant; hover-out uses `100ms EASE_OUT`.
- **Zero-latency frequent navigation**: Sidebar switches, tabs, and the `⌘K` Command Palette switch instantaneously (`tx.instant()` — Raycast / 100+-per-day rule).
- **Reduced motion**: Respect `ui.reduced_motion` in `ur-desktop` and `@media (prefers-reduced-motion: reduce)` in `/ui`.

---

## 7. Conventional Commits & Pull Request Checklist

### Commit Message Format

Follow [Conventional Commits](https://www.conventionalcommits.org/):

```text
<type>(<optional-scope>): <concise imperative summary>
```

Common types: `feat`, `fix`, `docs`, `refactor`, `perf`, `test`, `chore`, `ci`.  
Recommended scopes: `ur-core`, `ur-providers`, `ur-storage`, `ur-translators`, `ur-routing`, `ur-agents`, `ur-gateway`, `ur-cli`, `ur-desktop`, `console`, `docs`.

Examples:
- `feat(ur-providers): add Acme AI provider catalog entry and tests`
- `fix(ur-translators): preserve reasoning signatures across interleaved tool deltas`
- `perf(ur-routing): avoid extra allocations in cache-optimized combo hash`
- `docs: clarify Rune headless --snap workflow for dark and light verification`

### Pull Request Checklist

Before marking your PR ready for review:

- [ ] `cargo fmt --all -- --check` passes cleanly.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings.
- [ ] `RUSTFLAGS="-D warnings" cargo test --workspace` passes with all unit and integration tests green.
- [ ] New functionality or bug fixes include targeted regression tests.
- [ ] For `ur-desktop` or `/ui` changes: verified with headless Rune `--tree` and `--snap` in **both Light and Dark themes** (screenshots attached to the PR description) and compliant with Kumo + Emil Kowalski standards.
- [ ] No API keys, OAuth tokens, `.master.key` files, or sensitive local configs are included in commits or screenshots.
- [ ] Relevant documentation (`README.md`, `ARCHITECTURE.md`, or `CHANGELOG.md`) is updated where behavior or public contracts changed.
