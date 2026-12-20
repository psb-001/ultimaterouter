//! Unified catalog of 42 coding agents, IDE extensions, desktop IDEs, agent frameworks,
//! cloud agents, and ACP backends integrated with **Ultimate Router**.
//!
//! Synthesizes integrations from `claude-code-router` (10 profile kinds), `9router`
//! (25 CLI tools + MITM IDEs), and `OmniRoute` (40 CLI tools + 15 ACP backends + 4 Cloud Agents).

use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use ur_core::{UrError, WireFormat};

/// Exact count of built-in coding agent & CLI tool integrations in the catalog.
pub const AGENT_COUNT: usize = 42;

/// High-level classification of a coding agent or CLI tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentCategory {
    CliCoder,
    IdeExtension,
    DesktopIde,
    AgentFramework,
    CloudAgent,
    AcpBackend,
}

impl AgentCategory {
    /// Canonical kebab-case representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CliCoder => "cli-coder",
            Self::IdeExtension => "ide-extension",
            Self::DesktopIde => "desktop-ide",
            Self::AgentFramework => "agent-framework",
            Self::CloudAgent => "cloud-agent",
            Self::AcpBackend => "acp-backend",
        }
    }

    /// Human-readable display label for CLI tables and UI tabs.
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::CliCoder => "CLI Coder",
            Self::IdeExtension => "IDE Extension",
            Self::DesktopIde => "Desktop IDE",
            Self::AgentFramework => "Agent Framework",
            Self::CloudAgent => "Cloud Agent",
            Self::AcpBackend => "ACP Backend",
        }
    }

    /// All defined categories.
    pub fn all() -> &'static [AgentCategory] {
        &[
            Self::CliCoder,
            Self::IdeExtension,
            Self::DesktopIde,
            Self::AgentFramework,
            Self::CloudAgent,
            Self::AcpBackend,
        ]
    }
}

impl fmt::Display for AgentCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentCategory {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "cli-coder" | "cli" | "coder" => Ok(Self::CliCoder),
            "ide-extension" | "extension" => Ok(Self::IdeExtension),
            "desktop-ide" | "ide" | "desktop" => Ok(Self::DesktopIde),
            "agent-framework" | "framework" | "agent" => Ok(Self::AgentFramework),
            "cloud-agent" | "cloud" => Ok(Self::CloudAgent),
            "acp-backend" | "acp" => Ok(Self::AcpBackend),
            _ => Err(UrError::validation(format!(
                "unknown agent category: '{s}'"
            ))),
        }
    }
}

/// Complete specification of a coding agent, CLI tool, IDE, or cloud/ACP harness.
///
/// Placeholder tokens used in `env_vars`:
/// - `{base_url}` — Gateway root URL without trailing slash (e.g. `http://127.0.0.1:3456`)
/// - `{anthropic_base_url}` — Anthropic Messages base URL (`{base_url}`)
/// - `{openai_base_url}` — OpenAI-compatible base URL (`{base_url}/v1`)
/// - `{gemini_base_url}` — Google Gemini v1beta base URL (`{base_url}/v1beta`)
/// - `{api_key}` — Gateway client API key
/// - `{model}` — Selected model or routing target
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub category: AgentCategory,
    pub description: &'static str,
    pub binary_names: Vec<&'static str>,
    pub preferred_wire_format: WireFormat,
    pub config_path_template: Option<&'static str>,
    pub env_vars: Vec<(&'static str, &'static str)>,
    pub supports_auto_patch: bool,
    pub supports_acp: bool,
    pub launch_command: Option<&'static str>,
    pub setup_instructions: &'static str,
    pub sources: Vec<&'static str>,
}

impl AgentSpec {
    /// Sensible default model specifier for snippet previews and config patching when
    /// the caller does not pass an explicit model override.
    pub fn default_model(&self) -> &'static str {
        match self.preferred_wire_format {
            WireFormat::AnthropicMessages => "claude-sonnet-4-6",
            WireFormat::OpenAiResponses | WireFormat::Codex => "gpt-5-codex",
            WireFormat::Gemini | WireFormat::GeminiCli | WireFormat::Antigravity => {
                "gemini-2.5-pro"
            }
            WireFormat::Kiro => "claude-sonnet-4-5",
            _ => "claude-sonnet-4-6",
        }
    }
}

static AGENT_CATALOG: OnceLock<Vec<AgentSpec>> = OnceLock::new();

/// Return the complete catalog of all 42 built-in coding agents and CLI tools.
pub fn all_agents() -> &'static [AgentSpec] {
    AGENT_CATALOG.get_or_init(build_catalog).as_slice()
}

/// Look up an `AgentSpec` by canonical ID or common shorthand alias (case-insensitive).
pub fn find_agent(id_or_alias: &str) -> Option<&'static AgentSpec> {
    let normalized = id_or_alias.trim().to_ascii_lowercase().replace('_', "-");
    if normalized.is_empty() {
        return None;
    }

    let canonical = match normalized.as_str() {
        "claude" | "cc" | "claudecode" => "claude-code",
        "openai-codex" | "cx" => "codex",
        "gemini" | "gc" => "gemini-cli",
        "oc" => "opencode",
        "roo" => "roo-code",
        "kilo" | "kilocode" => "kilo-code",
        "droid" | "factory" => "factory-droid",
        "qwen" => "qwen-code",
        "vibe" | "vibe-acp" => "mistral-vibe",
        "copilot" | "gh-copilot" => "github-copilot",
        "hermes-agent" => "hermes",
        "claude-cowork" | "cowork-3p" => "cowork",
        "grok" | "grok-cli" => "grok-build",
        "deepseek" => "deepseek-tui",
        "pi-coding-agent" => "pi",
        "oh-my-pi" => "omp",
        "charm-crush" => "crush",
        "forgecode" => "forge",
        "antigravity" | "agy" => "antigravity-ide",
        "kiro" => "kiro-ide",
        "trae" => "trae-ide",
        "codebuddy-cn" | "codebuddy-intl" => "codebuddy",
        "augment" | "augment-cli" => "auggie",
        "amazonq" | "q" => "amazon-q",
        other => other,
    };

    all_agents().iter().find(|spec| spec.id == canonical)
}

/// Filter catalog entries by `AgentCategory`.
pub fn agents_by_category(category: AgentCategory) -> Vec<&'static AgentSpec> {
    all_agents()
        .iter()
        .filter(|spec| spec.category == category)
        .collect()
}

/// Return all agents that support safe, backup-preserving one-click config patching.
pub fn auto_patchable_agents() -> Vec<&'static AgentSpec> {
    all_agents()
        .iter()
        .filter(|spec| spec.supports_auto_patch)
        .collect()
}

/// Return all agents that support the Agent Client Protocol (ACP) natively or via stdio adapter.
pub fn acp_capable_agents() -> Vec<&'static AgentSpec> {
    all_agents()
        .iter()
        .filter(|spec| spec.supports_acp)
        .collect()
}

/// Known shorthand aliases for a canonical agent ID.
pub fn agent_aliases(id: &str) -> &'static [&'static str] {
    match id {
        "claude-code" => &["claude", "cc", "claudecode"],
        "codex" => &["openai-codex", "cx"],
        "gemini-cli" => &["gemini", "gc"],
        "opencode" => &["oc"],
        "roo-code" => &["roo"],
        "kilo-code" => &["kilo", "kilocode"],
        "factory-droid" => &["droid", "factory"],
        "qwen-code" => &["qwen"],
        "mistral-vibe" => &["vibe", "vibe-acp"],
        "github-copilot" => &["copilot", "gh-copilot"],
        "hermes" => &["hermes-agent"],
        "cowork" => &["claude-cowork"],
        "grok-build" => &["grok", "grok-cli"],
        "deepseek-tui" => &["deepseek"],
        "pi" => &["pi-coding-agent"],
        "omp" => &["oh-my-pi"],
        "crush" => &["charm-crush"],
        "forge" => &["forgecode"],
        "antigravity-ide" => &["antigravity", "agy"],
        "kiro-ide" => &["kiro"],
        "trae-ide" => &["trae"],
        "codebuddy" => &["codebuddy-cn", "codebuddy-intl"],
        "auggie" => &["augment", "augment-cli"],
        "amazon-q" => &["amazonq", "q"],
        _ => &[],
    }
}

fn build_catalog() -> Vec<AgentSpec> {
    vec![
        // 1. Claude Code
        AgentSpec {
            id: "claude-code",
            name: "Claude Code",
            category: AgentCategory::CliCoder,
            description: "Anthropic's official agentic coding CLI with full scenario routing, subagent tags, and statusline telemetry.",
            binary_names: vec!["claude"],
            preferred_wire_format: WireFormat::AnthropicMessages,
            config_path_template: Some("~/.claude/settings.json"),
            env_vars: vec![
                ("ANTHROPIC_BASE_URL", "{anthropic_base_url}"),
                ("ANTHROPIC_API_KEY", "{api_key}"),
                ("ANTHROPIC_MODEL", "{model}"),
                ("API_TIMEOUT_MS", "600000"),
                ("NO_PROXY", "127.0.0.1,localhost"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("claude"),
            setup_instructions: "Run `ur agent setup claude-code` to patch ~/.claude/settings.json, or launch via `ur code` / shell exports.",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 2. OpenAI Codex CLI
        AgentSpec {
            id: "codex",
            name: "OpenAI Codex CLI",
            category: AgentCategory::CliCoder,
            description: "OpenAI's terminal coding agent speaking the Responses API with custom model provider support in config.toml.",
            binary_names: vec!["codex"],
            preferred_wire_format: WireFormat::OpenAiResponses,
            config_path_template: Some("~/.codex/config.toml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
                ("CODEX_MODEL", "{model}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("codex"),
            setup_instructions: "Run `ur agent setup codex` to add [model_providers.ultimate_router] to ~/.codex/config.toml with wire_api = \"responses\".",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 3. Gemini CLI
        AgentSpec {
            id: "gemini-cli",
            name: "Gemini CLI",
            category: AgentCategory::CliCoder,
            description: "Google's open-source terminal AI coding agent with native Gemini API and native `--acp` protocol support.",
            binary_names: vec!["gemini"],
            preferred_wire_format: WireFormat::Gemini,
            config_path_template: Some("~/.gemini/settings.json"),
            env_vars: vec![
                ("GEMINI_API_BASE_URL", "{gemini_base_url}"),
                ("GOOGLE_GEMINI_BASE_URL", "{gemini_base_url}"),
                ("GEMINI_API_KEY", "{api_key}"),
                ("GEMINI_MODEL", "{model}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("gemini"),
            setup_instructions: "Run `ur agent setup gemini-cli` to patch ~/.gemini/settings.json or export GEMINI_API_BASE_URL and GEMINI_API_KEY.",
            sources: vec!["9router", "omniroute"],
        },
        // 4. OpenCode
        AgentSpec {
            id: "opencode",
            name: "OpenCode",
            category: AgentCategory::CliCoder,
            description: "Open-source multi-provider terminal & desktop coding agent configured via ~/.config/opencode/opencode.json.",
            binary_names: vec!["opencode"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.config/opencode/opencode.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
                ("ANTHROPIC_BASE_URL", "{anthropic_base_url}"),
                ("ANTHROPIC_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("opencode"),
            setup_instructions: "Run `ur agent setup opencode` to register the `ultimate-router` provider in ~/.config/opencode/opencode.json.",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 5. Cline
        AgentSpec {
            id: "cline",
            name: "Cline",
            category: AgentCategory::IdeExtension,
            description: "Autonomous VS Code & CLI coding agent supporting Plan/Act modes with OpenAI-compatible provider routing.",
            binary_names: vec!["cline"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.cline/data/globalState.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("cline"),
            setup_instructions: "Run `ur agent setup cline` to patch ~/.cline/data/globalState.json or configure OpenAI Compatible provider in Cline settings.",
            sources: vec!["9router", "omniroute"],
        },
        // 6. Roo Code
        AgentSpec {
            id: "roo-code",
            name: "Roo Code",
            category: AgentCategory::IdeExtension,
            description: "Multi-mode VS Code AI coding extension with OpenAI-compatible custom endpoint and mode-based model switching.",
            binary_names: vec!["roo"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Open Roo Code Settings -> API Provider -> select 'OpenAI Compatible' -> set Base URL to {openai_base_url}, API Key, and Model ID.",
            sources: vec!["9router", "omniroute"],
        },
        // 7. Kilo Code
        AgentSpec {
            id: "kilo-code",
            name: "Kilo Code",
            category: AgentCategory::IdeExtension,
            description: "Open-source AI coding extension and CLI supporting custom OpenAI-compatible routing profiles.",
            binary_names: vec!["kilo", "kilocode"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.local/share/kilo/auth.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("kilo"),
            setup_instructions: "Run `ur agent setup kilo-code` to register Ultimate Router in ~/.local/share/kilo/auth.json.",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 8. Cursor
        AgentSpec {
            id: "cursor",
            name: "Cursor",
            category: AgentCategory::DesktopIde,
            description: "AI-native code editor & headless Cursor Agent CLI with custom OpenAI base URL override support.",
            binary_names: vec!["cursor", "cursor-agent"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: true,
            launch_command: Some("cursor"),
            setup_instructions: "Open Cursor Settings -> Models -> enable OpenAI API Key -> toggle 'Override OpenAI Base URL' to {openai_base_url} (use a tunnel URL if Cursor routes via cloud).",
            sources: vec!["9router", "omniroute"],
        },
        // 9. Windsurf
        AgentSpec {
            id: "windsurf",
            name: "Windsurf",
            category: AgentCategory::DesktopIde,
            description: "Codeium/Windsurf agentic IDE with Cascade workflows and BYOK OpenAI-compatible endpoint support.",
            binary_names: vec!["windsurf"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("windsurf"),
            setup_instructions: "In Windsurf Settings -> Cascade / Custom Providers, configure an OpenAI-compatible endpoint pointing to {openai_base_url}.",
            sources: vec!["9router", "omniroute"],
        },
        // 10. Factory Droid
        AgentSpec {
            id: "factory-droid",
            name: "Factory Droid",
            category: AgentCategory::CliCoder,
            description: "Factory's terminal software engineering agent with custom_models support in ~/.factory/settings.json.",
            binary_names: vec!["droid"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.factory/settings.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("droid"),
            setup_instructions: "Run `ur agent setup factory-droid` to add an Ultimate Router entry to custom_models[] in ~/.factory/settings.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 11. Aider
        AgentSpec {
            id: "aider",
            name: "Aider",
            category: AgentCategory::CliCoder,
            description: "Git-native AI pair-programming CLI supporting YAML configuration in ~/.aider.conf.yml and ACP stdio wrapping.",
            binary_names: vec!["aider"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.aider.conf.yml"),
            env_vars: vec![
                ("OPENAI_API_BASE", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
                ("AIDER_MODEL", "openai/{model}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("aider"),
            setup_instructions: "Run `ur agent setup aider` to configure ~/.aider.conf.yml or export OPENAI_API_BASE={openai_base_url}.",
            sources: vec!["omniroute"],
        },
        // 12. Continue
        AgentSpec {
            id: "continue",
            name: "Continue",
            category: AgentCategory::IdeExtension,
            description: "Open-source VS Code & JetBrains AI coding assistant configured via ~/.continue/config.json.",
            binary_names: vec!["cn", "continue"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.continue/config.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("cn"),
            setup_instructions: "Run `ur agent setup continue` to add an Ultimate Router OpenAI model entry to ~/.continue/config.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 13. Goose
        AgentSpec {
            id: "goose",
            name: "Goose",
            category: AgentCategory::AgentFramework,
            description: "Block / Linux Foundation open-source autonomous developer agent configured via ~/.config/goose/config.yaml.",
            binary_names: vec!["goose"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.config/goose/config.yaml"),
            env_vars: vec![
                ("GOOSE_PROVIDER", "openai"),
                ("GOOSE_MODEL", "{model}"),
                ("OPENAI_HOST", "{base_url}"),
                ("OPENAI_BASE_PATH", "v1/chat/completions"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("goose session"),
            setup_instructions: "Run `ur agent setup goose` to update ~/.config/goose/config.yaml with OPENAI_HOST={base_url}.",
            sources: vec!["omniroute"],
        },
        // 14. Sourcegraph Amp
        AgentSpec {
            id: "amp",
            name: "Sourcegraph Amp",
            category: AgentCategory::CliCoder,
            description: "Sourcegraph's agentic coding CLI routed through OpenAI-compatible environment variables.",
            binary_names: vec!["amp"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("amp"),
            setup_instructions: "Export OPENAI_BASE_URL={openai_base_url} and OPENAI_API_KEY, then launch `amp` or run `ur run amp`.",
            sources: vec!["9router", "omniroute"],
        },
        // 15. Qwen Code
        AgentSpec {
            id: "qwen-code",
            name: "Qwen Code",
            category: AgentCategory::CliCoder,
            description: "Alibaba's Qwen coding agent CLI supporting OpenAI-compatible routing in ~/.qwen/settings.json and native `--acp`.",
            binary_names: vec!["qwen"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.qwen/settings.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
                ("OPENAI_MODEL", "{model}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("qwen"),
            setup_instructions: "Run `ur agent setup qwen-code` to set security.auth.selectedType=\"openai\" and baseUrl in ~/.qwen/settings.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 16. Mistral Vibe
        AgentSpec {
            id: "mistral-vibe",
            name: "Mistral Vibe",
            category: AgentCategory::AcpBackend,
            description: "Mistral's coding CLI and native `vibe-acp` Agent Client Protocol harness configured in ~/.vibe/config.toml.",
            binary_names: vec!["vibe", "vibe-acp"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.vibe/config.toml"),
            env_vars: vec![
                ("MISTRAL_API_BASE", "{openai_base_url}"),
                ("MISTRAL_API_KEY", "{api_key}"),
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("vibe"),
            setup_instructions: "Run `ur agent setup mistral-vibe` to configure [providers.ultimate_router] in ~/.vibe/config.toml.",
            sources: vec!["omniroute"],
        },
        // 17. GitHub Copilot
        AgentSpec {
            id: "github-copilot",
            name: "GitHub Copilot",
            category: AgentCategory::IdeExtension,
            description: "GitHub Copilot Chat custom language model integration via VS Code chatLanguageModels.json and BYOK endpoint.",
            binary_names: vec!["copilot", "github-copilot-cli"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.config/Code/User/chatLanguageModels.json"),
            env_vars: vec![
                ("COPILOT_PROVIDER_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Run `ur agent setup github-copilot` to register Ultimate Router in VS Code's chatLanguageModels.json (BYOK).",
            sources: vec!["9router", "omniroute"],
        },
        // 18. Zed
        AgentSpec {
            id: "zed",
            name: "Zed",
            category: AgentCategory::DesktopIde,
            description: "High-performance Rust editor with built-in agent panel supporting custom OpenAI-compatible providers in settings.json.",
            binary_names: vec!["zed"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.config/zed/settings.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("zed"),
            setup_instructions: "Run `ur agent setup zed` to add language_models.openai.api_url to ~/.config/zed/settings.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 19. Hermes Agent
        AgentSpec {
            id: "hermes",
            name: "Hermes Agent",
            category: AgentCategory::AgentFramework,
            description: "Multi-role autonomous agent framework supporting primary + 16 auxiliary role slots via ~/.hermes/config.yaml.",
            binary_names: vec!["hermes"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.hermes/config.yaml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("hermes"),
            setup_instructions: "Run `ur agent setup hermes` to configure model.provider=custom and base_url in ~/.hermes/config.yaml.",
            sources: vec!["9router", "omniroute"],
        },
        // 20. OpenClaw
        AgentSpec {
            id: "openclaw",
            name: "OpenClaw",
            category: AgentCategory::AgentFramework,
            description: "Multi-agent orchestration runtime with per-agent model registries configured in ~/.openclaw/openclaw.json.",
            binary_names: vec!["openclaw"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.openclaw/openclaw.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("openclaw"),
            setup_instructions: "Run `ur agent setup openclaw` to register models.providers.ultimate-router in ~/.openclaw/openclaw.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 21. Claude Cowork
        AgentSpec {
            id: "cowork",
            name: "Claude Cowork",
            category: AgentCategory::DesktopIde,
            description: "Claude Desktop third-party inference profile bridge (Claude-3p) routing Anthropic Messages through Ultimate Router.",
            binary_names: vec![],
            preferred_wire_format: WireFormat::AnthropicMessages,
            config_path_template: Some("~/.config/Claude-3p/config.json"),
            env_vars: vec![
                ("ANTHROPIC_BASE_URL", "{anthropic_base_url}"),
                ("ANTHROPIC_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Run `ur agent setup cowork` to write the Claude-3p inference profile pointing at {anthropic_base_url}.",
            sources: vec!["9router"],
        },
        // 22. Devin
        AgentSpec {
            id: "devin",
            name: "Devin",
            category: AgentCategory::CloudAgent,
            description: "Cognition's Devin Cloud Agent & local Devin CLI ACP harness (`devin acp`).",
            binary_names: vec!["devin"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("DEVIN_API_BASE", "{openai_base_url}"),
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: true,
            launch_command: Some("devin"),
            setup_instructions: "Run `devin auth login` for local ACP bridging, or configure Devin Cloud API credentials in Ultimate Router.",
            sources: vec!["9router", "omniroute"],
        },
        // 23. Google Jules
        AgentSpec {
            id: "jules",
            name: "Google Jules",
            category: AgentCategory::CloudAgent,
            description: "Google's asynchronous cloud coding agent integrated via the Ultimate Router cloud-agent dispatch surface.",
            binary_names: vec!["jules"],
            preferred_wire_format: WireFormat::Gemini,
            config_path_template: None,
            env_vars: vec![
                ("GEMINI_API_BASE_URL", "{gemini_base_url}"),
                ("JULES_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("jules"),
            setup_instructions: "Configure your Google Jules API token in Ultimate Router providers to dispatch async cloud coding tasks.",
            sources: vec!["omniroute"],
        },
        // 24. Grok Build
        AgentSpec {
            id: "grok-build",
            name: "Grok Build",
            category: AgentCategory::CliCoder,
            description: "xAI's Grok Build terminal coding TUI supporting custom model entries and subagent slots in ~/.grok/config.toml.",
            binary_names: vec!["grok"],
            preferred_wire_format: WireFormat::OpenAiResponses,
            config_path_template: Some("~/.grok/config.toml"),
            env_vars: vec![
                ("XAI_BASE_URL", "{openai_base_url}"),
                ("XAI_API_KEY", "{api_key}"),
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("grok"),
            setup_instructions: "Run `ur agent setup grok-build` to register [model.ultimate_router] in ~/.grok/config.toml.",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 25. DeepSeek TUI
        AgentSpec {
            id: "deepseek-tui",
            name: "DeepSeek TUI",
            category: AgentCategory::CliCoder,
            description: "Terminal coding interface for DeepSeek models supporting custom OpenAI provider config in ~/.deepseek/config.toml.",
            binary_names: vec!["deepseek", "deepseek-tui"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.deepseek/config.toml"),
            env_vars: vec![
                ("DEEPSEEK_BASE_URL", "{openai_base_url}"),
                ("DEEPSEEK_API_KEY", "{api_key}"),
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("deepseek"),
            setup_instructions: "Run `ur agent setup deepseek-tui` to update [openai] in ~/.deepseek/config.toml.",
            sources: vec!["9router", "omniroute"],
        },
        // 26. CodeWhale
        AgentSpec {
            id: "codewhale",
            name: "CodeWhale",
            category: AgentCategory::CliCoder,
            description: "Terminal AI coding assistant configured with an [openai] section in ~/.codewhale/config.toml.",
            binary_names: vec!["codewhale"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.codewhale/config.toml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("codewhale"),
            setup_instructions: "Run `ur agent setup codewhale` to configure [openai] base_url and api_key in ~/.codewhale/config.toml.",
            sources: vec!["9router", "omniroute"],
        },
        // 27. jcode
        AgentSpec {
            id: "jcode",
            name: "jcode",
            category: AgentCategory::CliCoder,
            description: "Fast Rust/terminal coding agent with multi-provider TOML configuration in ~/.jcode/config.toml.",
            binary_names: vec!["jcode"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.jcode/config.toml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("jcode"),
            setup_instructions: "Run `ur agent setup jcode` to register [providers.ultimate_router] in ~/.jcode/config.toml.",
            sources: vec!["9router", "omniroute"],
        },
        // 28. Pi Coding Agent
        AgentSpec {
            id: "pi",
            name: "Pi Coding Agent",
            category: AgentCategory::CliCoder,
            description: "Minimal extensible coding agent (`pi-coding-agent`) configured via ~/.pi/agent/models.json.",
            binary_names: vec!["pi"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.pi/agent/models.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("pi"),
            setup_instructions: "Run `ur agent setup pi` to register providers.ultimate-router in ~/.pi/agent/models.json.",
            sources: vec!["claude-code-router", "9router", "omniroute"],
        },
        // 29. Oh My Pi
        AgentSpec {
            id: "omp",
            name: "Oh My Pi",
            category: AgentCategory::AgentFramework,
            description: "Enhanced multi-provider distribution of Pi (`omp`) configured via ~/.omp/agent/models.yml.",
            binary_names: vec!["omp"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.omp/agent/models.yml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("omp"),
            setup_instructions: "Run `ur agent setup omp` to configure the Ultimate Router provider block in ~/.omp/agent/models.yml.",
            sources: vec!["9router", "omniroute"],
        },
        // 30. Charm Crush
        AgentSpec {
            id: "crush",
            name: "Charm Crush",
            category: AgentCategory::CliCoder,
            description: "Charmbracelet's glamorous terminal coding agent supporting `openai-compat` providers in ~/.config/crush/crush.json.",
            binary_names: vec!["crush"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.config/crush/crush.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("crush"),
            setup_instructions: "Run `ur agent setup crush` to register ultimate-router as an openai-compat provider in ~/.config/crush/crush.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 31. ForgeCode
        AgentSpec {
            id: "forge",
            name: "ForgeCode",
            category: AgentCategory::CliCoder,
            description: "AI software engineering CLI configured via ~/.forge/config.toml with ACP stdio adapter support.",
            binary_names: vec!["forge"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.forge/config.toml"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("forge"),
            setup_instructions: "Run `ur agent setup forge` to configure [openai] in ~/.forge/config.toml.",
            sources: vec!["9router", "omniroute"],
        },
        // 32. Smelt
        AgentSpec {
            id: "smelt",
            name: "Smelt",
            category: AgentCategory::CliCoder,
            description: "Lightweight AI coding CLI configured via top-level baseUrl/apiKey/model fields in ~/.smelt/config.json.",
            binary_names: vec!["smelt"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.smelt/config.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("smelt"),
            setup_instructions: "Run `ur agent setup smelt` to configure ~/.smelt/config.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 33. OpenDesign
        AgentSpec {
            id: "opendesign",
            name: "OpenDesign",
            category: AgentCategory::AgentFramework,
            description: "Design-to-code agent skill pack installed into Claude Code, Cursor, Codex, Gemini CLI, or OpenCode.",
            binary_names: vec!["opendesign"],
            preferred_wire_format: WireFormat::AnthropicMessages,
            config_path_template: None,
            env_vars: vec![
                ("ANTHROPIC_BASE_URL", "{anthropic_base_url}"),
                ("ANTHROPIC_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Install the OpenDesign skills pack into your host coding agent (Claude Code / OpenCode / Codex); it automatically inherits Ultimate Router routing.",
            sources: vec!["9router"],
        },
        // 34. Antigravity IDE
        AgentSpec {
            id: "antigravity-ide",
            name: "Antigravity IDE",
            category: AgentCategory::DesktopIde,
            description: "Google Antigravity agentic IDE bridged via Ultimate Router's Antigravity wire format and local agent bridge.",
            binary_names: vec!["antigravity", "agy"],
            preferred_wire_format: WireFormat::Antigravity,
            config_path_template: None,
            env_vars: vec![
                ("ULTIMATE_ROUTER_BASE_URL", "{base_url}"),
                ("GEMINI_API_BASE_URL", "{gemini_base_url}"),
                ("GEMINI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("antigravity"),
            setup_instructions: "Enable the Antigravity IDE bridge in Ultimate Router settings or point custom model endpoints to {gemini_base_url}.",
            sources: vec!["9router", "omniroute"],
        },
        // 35. Kiro IDE
        AgentSpec {
            id: "kiro-ide",
            name: "Kiro IDE",
            category: AgentCategory::DesktopIde,
            description: "AWS Kiro spec-driven agentic IDE integrated via Kiro wire format and Ultimate Router's local bridge.",
            binary_names: vec!["kiro", "kiro-cli"],
            preferred_wire_format: WireFormat::Kiro,
            config_path_template: None,
            env_vars: vec![
                ("ULTIMATE_ROUTER_BASE_URL", "{base_url}"),
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("kiro"),
            setup_instructions: "Enable the Kiro IDE bridge or configure a custom OpenAI-compatible provider in Kiro pointing to {openai_base_url}.",
            sources: vec!["9router", "omniroute"],
        },
        // 36. Trae IDE
        AgentSpec {
            id: "trae-ide",
            name: "Trae IDE",
            category: AgentCategory::DesktopIde,
            description: "ByteDance's Trae AI IDE with SOLO agent workflows and custom OpenAI-compatible model endpoint support.",
            binary_names: vec!["trae"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: Some("trae"),
            setup_instructions: "In Trae IDE -> Settings -> Models -> Add Custom Model, select OpenAI-compatible and enter {openai_base_url} with your Ultimate Router API key.",
            sources: vec!["9router", "omniroute"],
        },
        // 37. Qoder
        AgentSpec {
            id: "qoder",
            name: "Qoder",
            category: AgentCategory::AcpBackend,
            description: "Alibaba Qoder coding IDE and CLI ACP harness supporting custom OpenAI-compatible gateway routing.",
            binary_names: vec!["qoder", "qodercli"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.qoder/config.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("qoder"),
            setup_instructions: "Run `ur agent setup qoder` to configure ~/.qoder/config.json or export OPENAI_BASE_URL={openai_base_url}.",
            sources: vec!["9router", "omniroute"],
        },
        // 38. CodeBuddy
        AgentSpec {
            id: "codebuddy",
            name: "CodeBuddy",
            category: AgentCategory::IdeExtension,
            description: "Tencent CodeBuddy (CN & International) coding assistant extension and CLI with custom provider routing.",
            binary_names: vec!["codebuddy"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.codebuddy/config.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: false,
            launch_command: Some("codebuddy"),
            setup_instructions: "Run `ur agent setup codebuddy` to register Ultimate Router in ~/.codebuddy/config.json.",
            sources: vec!["9router", "omniroute"],
        },
        // 39. OpenAI Codex Cloud
        AgentSpec {
            id: "codex-cloud",
            name: "OpenAI Codex Cloud",
            category: AgentCategory::CloudAgent,
            description: "OpenAI's asynchronous cloud sandbox coding agent dispatched via Ultimate Router's cloud agent API.",
            binary_names: vec![],
            preferred_wire_format: WireFormat::OpenAiResponses,
            config_path_template: None,
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Link your OpenAI / Codex account in Ultimate Router to dispatch and poll Codex Cloud sandbox tasks.",
            sources: vec!["omniroute"],
        },
        // 40. Cursor Cloud Agents
        AgentSpec {
            id: "cursor-cloud",
            name: "Cursor Cloud Agents",
            category: AgentCategory::CloudAgent,
            description: "Cursor's background cloud coding agents orchestrated asynchronously through Ultimate Router.",
            binary_names: vec![],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: None,
            env_vars: vec![
                ("CURSOR_API_BASE", "{openai_base_url}"),
                ("CURSOR_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: false,
            launch_command: None,
            setup_instructions: "Add your Cursor API key in Ultimate Router providers to launch and track Cursor Cloud background tasks.",
            sources: vec!["omniroute"],
        },
        // 41. Augment Auggie CLI
        AgentSpec {
            id: "auggie",
            name: "Augment Auggie CLI",
            category: AgentCategory::AcpBackend,
            description: "Augment Code's terminal agent and ACP stdio backend configured via ~/.augment/settings.json.",
            binary_names: vec!["auggie"],
            preferred_wire_format: WireFormat::OpenAiChat,
            config_path_template: Some("~/.augment/settings.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: true,
            supports_acp: true,
            launch_command: Some("auggie"),
            setup_instructions: "Run `ur agent setup auggie` to configure ~/.augment/settings.json or launch `auggie` with Ultimate Router env vars.",
            sources: vec!["omniroute"],
        },
        // 42. Amazon Q Developer CLI
        AgentSpec {
            id: "amazon-q",
            name: "Amazon Q Developer CLI",
            category: AgentCategory::AcpBackend,
            description: "AWS Amazon Q Developer terminal assistant with ACP stdio integration and Kiro/CodeWhisperer wire compatibility.",
            binary_names: vec!["amazon-q", "qchat", "q"],
            preferred_wire_format: WireFormat::Kiro,
            config_path_template: Some("~/.aws/amazonq/config.json"),
            env_vars: vec![
                ("OPENAI_BASE_URL", "{openai_base_url}"),
                ("OPENAI_API_KEY", "{api_key}"),
            ],
            supports_auto_patch: false,
            supports_acp: true,
            launch_command: Some("q chat"),
            setup_instructions: "Authenticate Amazon Q Developer CLI (`q login`) to expose it as an ACP backend or route compatible requests via Ultimate Router.",
            sources: vec!["omniroute"],
        },
    ]
}
