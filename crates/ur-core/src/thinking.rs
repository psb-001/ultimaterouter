//! Unified thinking-level suffix parser and `provider,model` / `provider/model` splitter.
//!
//! Supports model specifiers such as:
//! - `claude-opus-4-6(high)`
//! - `o3(xhigh)`
//! - `gemini-2.5-pro(16384)`
//! - `deepseek-r1(off)`
//! - `claude-sonnet-4-6(max)`
//! - `gpt-5(ultra)`
//! - `anthropic,claude-opus-4-6(high)` (CCR comma syntax)
//! - `openrouter,anthropic/claude-sonnet-4-6(medium)` (CCR comma + slashed model ID)
//! - `openai/o3(xhigh)` (9router / OmniRoute slash syntax)

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::UrError;
use crate::protocol::ThinkingConfig;

/// Known provider prefixes recognized for unambiguous `provider/model` slash splitting.
pub const KNOWN_PROVIDER_PREFIXES: &[&str] = &[
    "openai",
    "anthropic",
    "claude",
    "claude-code",
    "google",
    "gemini",
    "gemini-cli",
    "vertex",
    "vertex-ai",
    "openrouter",
    "deepseek",
    "groq",
    "together",
    "togetherai",
    "fireworks",
    "mistral",
    "cohere",
    "xai",
    "grok",
    "perplexity",
    "cerebras",
    "sambanova",
    "nvidia",
    "nim",
    "ollama",
    "lmstudio",
    "lm-studio",
    "vllm",
    "llamacpp",
    "llama-cpp",
    "bedrock",
    "aws-bedrock",
    "azure",
    "azure-openai",
    "github",
    "github-copilot",
    "copilot",
    "codex",
    "openai-codex",
    "antigravity",
    "kiro",
    "cursor",
    "qwen",
    "qwen-code",
    "dashscope",
    "alibaba",
    "moonshot",
    "kimi",
    "zhipu",
    "glm",
    "minimax",
    "baichuan",
    "yi",
    "stepfun",
    "siliconflow",
    "volcengine",
    "doubao",
    "ark",
    "modelscope",
    "huggingface",
    "hf",
    "replicate",
    "cloudflare",
    "workers-ai",
    "deepinfra",
    "novita",
    "hyperbolic",
    "nebius",
    "chutes",
    "featherless",
    "kluster",
    "lambda",
    "lepton",
    "friendli",
    "parasail",
    "baseten",
    "anyscale",
    "ai21",
    "inflection",
    "clova",
    "naver",
    "amp",
    "iflow",
    "cline",
    "roo",
    "combo",
    "virtual",
    "auto",
    "local",
    "custom",
];

/// Unified thinking / reasoning level parsed from a model suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThinkingLevel {
    Off,
    None,
    Low,
    Medium,
    High,
    XHigh,
    Max,
    Ultra,
    Auto,
    Budget(u32),
}

impl ThinkingLevel {
    /// Whether this thinking level enables reasoning/thinking output.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off | Self::None | Self::Budget(0))
    }

    /// Default token budget mapping for Anthropic/Gemini-style thinking budgets.
    pub fn default_budget_tokens(&self) -> Option<u32> {
        match self {
            Self::Off | Self::None | Self::Auto => None,
            Self::Low => Some(2_048),
            Self::Medium => Some(8_192),
            Self::High => Some(16_384),
            Self::XHigh => Some(32_768),
            Self::Max => Some(65_536),
            Self::Ultra => Some(100_000),
            Self::Budget(n) => Some(*n),
        }
    }

    /// Canonical effort string representation suitable for reasoning-effort APIs.
    pub fn effort_str(&self) -> Option<&'static str> {
        match self {
            Self::Off | Self::None => Some("none"),
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
            Self::XHigh => Some("xhigh"),
            Self::Max => Some("max"),
            Self::Ultra => Some("ultra"),
            Self::Auto => Some("auto"),
            Self::Budget(0) => Some("none"),
            Self::Budget(1..=2_048) => Some("low"),
            Self::Budget(2_049..=8_192) => Some("medium"),
            Self::Budget(8_193..=16_384) => Some("high"),
            Self::Budget(16_385..=32_768) => Some("xhigh"),
            Self::Budget(32_769..=65_536) => Some("max"),
            Self::Budget(_) => Some("ultra"),
        }
    }

    /// Clamp effort into OpenAI's standard `reasoning_effort` values (`low` | `medium` | `high` | `xhigh`).
    pub fn openai_reasoning_effort(&self) -> Option<&'static str> {
        match self {
            Self::Off | Self::None | Self::Budget(0) => None,
            Self::Auto => Some("medium"),
            Self::Low | Self::Budget(1..=2_048) => Some("low"),
            Self::Medium | Self::Budget(2_049..=8_192) => Some("medium"),
            Self::High | Self::Budget(8_193..=16_384) => Some("high"),
            Self::XHigh | Self::Max | Self::Ultra | Self::Budget(_) => Some("xhigh"),
        }
    }

    /// Convert directly into a `ThinkingDirective`.
    pub fn into_directive(self, raw_suffix: impl Into<String>) -> ThinkingDirective {
        ThinkingDirective {
            level: self,
            enabled: self.is_enabled(),
            budget_tokens: self.default_budget_tokens(),
            effort: self.effort_str().map(str::to_string),
            raw_suffix: raw_suffix.into(),
        }
    }
}

impl fmt::Display for ThinkingLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::None => f.write_str("none"),
            Self::Low => f.write_str("low"),
            Self::Medium => f.write_str("medium"),
            Self::High => f.write_str("high"),
            Self::XHigh => f.write_str("xhigh"),
            Self::Max => f.write_str("max"),
            Self::Ultra => f.write_str("ultra"),
            Self::Auto => f.write_str("auto"),
            Self::Budget(n) => write!(f, "{n}"),
        }
    }
}

impl FromStr for ThinkingLevel {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "off" | "disabled" | "disable" | "false" => Ok(Self::Off),
            "none" | "minimal" => Ok(Self::None),
            "low" => Ok(Self::Low),
            "medium" | "med" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "xhigh" | "x-high" | "extra-high" | "very-high" => Ok(Self::XHigh),
            "max" | "maximum" => Ok(Self::Max),
            "ultra" => Ok(Self::Ultra),
            "auto" => Ok(Self::Auto),
            other => {
                if let Ok(budget) = other.parse::<u32>() {
                    Ok(Self::Budget(budget))
                } else {
                    Err(UrError::validation(format!(
                        "invalid thinking level: '{s}'"
                    )))
                }
            }
        }
    }
}

/// Resolved thinking directive extracted from a model specifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingDirective {
    pub level: ThinkingLevel,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub raw_suffix: String,
}

impl ThinkingDirective {
    /// Convert this directive into a canonical `ThinkingConfig`.
    pub fn to_thinking_config(&self) -> ThinkingConfig {
        ThinkingConfig {
            enabled: self.enabled,
            budget_tokens: self.budget_tokens,
            effort: self.effort.clone(),
        }
    }
}

/// Result of parsing a model specifier string into optional provider, clean model ID, and thinking directive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedModelSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingDirective>,
}

impl ParsedModelSpec {
    /// Render canonical `provider,model` (or `model` if provider is `None`).
    pub fn canonical_target(&self) -> String {
        match &self.provider {
            Some(p) => format!("{p},{}", self.model),
            None => self.model.clone(),
        }
    }
}

/// Returns `true` if `prefix` matches one of the built-in known provider prefixes (case-insensitive).
pub fn is_known_provider_prefix(prefix: &str) -> bool {
    let lower = prefix.trim().to_ascii_lowercase();
    KNOWN_PROVIDER_PREFIXES.contains(&lower.as_str())
}

/// Parse a model specification string into `ParsedModelSpec` using built-in known provider prefixes.
pub fn parse_model_spec(raw: &str) -> ParsedModelSpec {
    parse_model_spec_with_providers(raw, &[])
}

/// Parse a model specification string while also recognizing caller-supplied custom provider IDs
/// for `provider/model` slash splitting.
pub fn parse_model_spec_with_providers(raw: &str, extra_providers: &[&str]) -> ParsedModelSpec {
    let trimmed = raw.trim();

    // 1. Extract trailing `(<thinking_level>)` suffix if it parses as a valid ThinkingLevel.
    let (base, thinking) = extract_thinking_suffix(trimmed);

    // 2. Split provider + model:
    //    - CCR comma syntax (`provider,model`) takes precedence because it is always explicit,
    //      even when `model` itself contains slashes (e.g. `openrouter,anthropic/claude-opus-4-6`).
    if let Some((left, right)) = base.split_once(',') {
        let p = left.trim();
        let m = right.trim();
        if !p.is_empty() && !m.is_empty() {
            return ParsedModelSpec {
                provider: Some(p.to_string()),
                model: m.to_string(),
                thinking,
            };
        }
    }

    //    - 9router / OmniRoute slash syntax (`provider/model`) when the leading segment
    //      matches a known provider prefix or a configured custom provider ID.
    if let Some((left, right)) = base.split_once('/') {
        let p = left.trim();
        let m = right.trim();
        let is_extra = extra_providers.iter().any(|ep| ep.eq_ignore_ascii_case(p));
        if !p.is_empty() && !m.is_empty() && (is_known_provider_prefix(p) || is_extra) {
            return ParsedModelSpec {
                provider: Some(p.to_string()),
                model: m.to_string(),
                thinking,
            };
        }
    }

    ParsedModelSpec {
        provider: None,
        model: base.to_string(),
        thinking,
    }
}

/// Extract a trailing `(...)` thinking directive if the parenthesized token is a valid `ThinkingLevel`.
fn extract_thinking_suffix(input: &str) -> (&str, Option<ThinkingDirective>) {
    if !input.ends_with(')') {
        return (input, None);
    }

    let Some(open_idx) = input.rfind('(') else {
        return (input, None);
    };

    if open_idx == 0 {
        return (input, None);
    }

    let inner = input[open_idx + 1..input.len() - 1].trim();
    if inner.is_empty() || inner.contains('(') || inner.contains(')') {
        return (input, None);
    }

    if let Ok(level) = inner.parse::<ThinkingLevel>() {
        let model_part = input[..open_idx].trim_end();
        if !model_part.is_empty() {
            return (model_part, Some(level.into_directive(inner)));
        }
    }

    (input, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_thinking_levels_and_budgets() {
        let cases: &[(&str, &str, ThinkingLevel, bool, Option<u32>)] = &[
            (
                "claude-opus-4-6(high)",
                "claude-opus-4-6",
                ThinkingLevel::High,
                true,
                Some(16_384),
            ),
            ("o3(xhigh)", "o3", ThinkingLevel::XHigh, true, Some(32_768)),
            (
                "gemini-2.5-pro(16384)",
                "gemini-2.5-pro",
                ThinkingLevel::Budget(16_384),
                true,
                Some(16_384),
            ),
            (
                "deepseek-r1(off)",
                "deepseek-r1",
                ThinkingLevel::Off,
                false,
                None,
            ),
            (
                "claude-sonnet-4-6(max)",
                "claude-sonnet-4-6",
                ThinkingLevel::Max,
                true,
                Some(65_536),
            ),
            (
                "gpt-5(ultra)",
                "gpt-5",
                ThinkingLevel::Ultra,
                true,
                Some(100_000),
            ),
            ("model(auto)", "model", ThinkingLevel::Auto, true, None),
            ("model(none)", "model", ThinkingLevel::None, false, None),
            ("model(low)", "model", ThinkingLevel::Low, true, Some(2_048)),
            (
                "model(medium)",
                "model",
                ThinkingLevel::Medium,
                true,
                Some(8_192),
            ),
            (
                "gemini-2.5-flash(0)",
                "gemini-2.5-flash",
                ThinkingLevel::Budget(0),
                false,
                Some(0),
            ),
        ];

        for &(input, expected_model, expected_level, expected_enabled, expected_budget) in cases {
            let parsed = parse_model_spec(input);
            assert_eq!(parsed.provider, None, "input={input}");
            assert_eq!(parsed.model, expected_model, "input={input}");
            let dir = parsed.thinking.expect("expected thinking directive");
            assert_eq!(dir.level, expected_level, "input={input}");
            assert_eq!(dir.enabled, expected_enabled, "input={input}");
            assert_eq!(dir.budget_tokens, expected_budget, "input={input}");
        }
    }

    #[test]
    fn parses_ccr_comma_and_slash_providers() {
        let ccr = parse_model_spec("openrouter,anthropic/claude-opus-4-6(high)");
        assert_eq!(ccr.provider.as_deref(), Some("openrouter"));
        assert_eq!(ccr.model, "anthropic/claude-opus-4-6");
        assert_eq!(ccr.thinking.unwrap().level, ThinkingLevel::High);

        let slash_known = parse_model_spec("openai/o3(xhigh)");
        assert_eq!(slash_known.provider.as_deref(), Some("openai"));
        assert_eq!(slash_known.model, "o3");
        assert_eq!(slash_known.thinking.unwrap().level, ThinkingLevel::XHigh);

        let nested_slash = parse_model_spec("openrouter/meta-llama/llama-3.3-70b-instruct(low)");
        assert_eq!(nested_slash.provider.as_deref(), Some("openrouter"));
        assert_eq!(nested_slash.model, "meta-llama/llama-3.3-70b-instruct");
        assert_eq!(nested_slash.thinking.unwrap().level, ThinkingLevel::Low);

        // Unrecognized org namespace should NOT be stripped as provider
        let hf_org = parse_model_spec("meta-llama/llama-3.3-70b-instruct");
        assert_eq!(hf_org.provider, None);
        assert_eq!(hf_org.model, "meta-llama/llama-3.3-70b-instruct");
        assert_eq!(hf_org.thinking, None);

        // Custom provider ID explicitly passed in
        let custom =
            parse_model_spec_with_providers("my-corp-gateway/gpt-5(ultra)", &["my-corp-gateway"]);
        assert_eq!(custom.provider.as_deref(), Some("my-corp-gateway"));
        assert_eq!(custom.model, "gpt-5");
        assert_eq!(custom.thinking.unwrap().budget_tokens, Some(100_000));
    }

    #[test]
    fn preserves_non_thinking_parentheses() {
        let parsed = parse_model_spec("custom-model(preview)");
        assert_eq!(parsed.model, "custom-model(preview)");
        assert_eq!(parsed.thinking, None);
    }

    #[test]
    fn converts_directive_to_thinking_config() {
        let parsed = parse_model_spec("claude-opus-4-6(max)");
        let cfg = parsed.thinking.unwrap().to_thinking_config();
        assert!(cfg.enabled);
        assert_eq!(cfg.budget_tokens, Some(65_536));
        assert_eq!(cfg.effort.as_deref(), Some("max"));
    }
}
