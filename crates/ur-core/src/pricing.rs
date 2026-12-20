//! Built-in LLM pricing table and USD cost estimator.
//!
//! All prices are expressed in **USD per 1,000,000 tokens**.

use serde::{Deserialize, Serialize};

use crate::protocol::TokenUsage;
use crate::thinking::parse_model_spec;

/// Per-million-token pricing rates in USD.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPricing {
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_read_per_million: f64,
    pub cache_write_per_million: f64,
}

impl ModelPricing {
    pub const fn new(
        input_per_million: f64,
        output_per_million: f64,
        cache_read_per_million: f64,
        cache_write_per_million: f64,
    ) -> Self {
        Self {
            input_per_million,
            output_per_million,
            cache_read_per_million,
            cache_write_per_million,
        }
    }

    pub const fn simple(input_per_million: f64, output_per_million: f64) -> Self {
        Self {
            input_per_million,
            output_per_million,
            cache_read_per_million: input_per_million * 0.25,
            cache_write_per_million: input_per_million,
        }
    }

    pub const FREE: Self = Self::new(0.0, 0.0, 0.0, 0.0);
}

/// Ordered pricing table (most-specific model patterns first).
const PRICING_TABLE: &[(&str, ModelPricing)] = &[
    // ── Anthropic Claude ───────────────────────────────────────────────────────
    (
        "claude-opus-4-6",
        ModelPricing::new(5.00, 25.00, 0.50, 6.25),
    ),
    (
        "claude-opus-4.6",
        ModelPricing::new(5.00, 25.00, 0.50, 6.25),
    ),
    (
        "claude-opus-4-5",
        ModelPricing::new(5.00, 25.00, 0.50, 6.25),
    ),
    (
        "claude-opus-4.5",
        ModelPricing::new(5.00, 25.00, 0.50, 6.25),
    ),
    (
        "claude-opus-4-1",
        ModelPricing::new(15.00, 75.00, 1.50, 18.75),
    ),
    (
        "claude-opus-4.1",
        ModelPricing::new(15.00, 75.00, 1.50, 18.75),
    ),
    (
        "claude-opus-4",
        ModelPricing::new(15.00, 75.00, 1.50, 18.75),
    ),
    (
        "claude-3-opus",
        ModelPricing::new(15.00, 75.00, 1.50, 18.75),
    ),
    (
        "claude-sonnet-4-6",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-sonnet-4.6",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-sonnet-4-5",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-sonnet-4.5",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-sonnet-4",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-3-7-sonnet",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-3.7-sonnet",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-3-5-sonnet",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-3.5-sonnet",
        ModelPricing::new(3.00, 15.00, 0.30, 3.75),
    ),
    (
        "claude-haiku-4-5",
        ModelPricing::new(1.00, 5.00, 0.10, 1.25),
    ),
    (
        "claude-haiku-4.5",
        ModelPricing::new(1.00, 5.00, 0.10, 1.25),
    ),
    (
        "claude-3-5-haiku",
        ModelPricing::new(0.80, 4.00, 0.08, 1.00),
    ),
    (
        "claude-3.5-haiku",
        ModelPricing::new(0.80, 4.00, 0.08, 1.00),
    ),
    ("claude-3-haiku", ModelPricing::new(0.25, 1.25, 0.03, 0.30)),
    // ── OpenAI GPT & o-series ──────────────────────────────────────────────────
    ("gpt-5-nano", ModelPricing::new(0.05, 0.40, 0.005, 0.05)),
    ("gpt-5-mini", ModelPricing::new(0.25, 2.00, 0.025, 0.25)),
    ("gpt-5-pro", ModelPricing::new(15.00, 120.00, 1.50, 15.00)),
    ("gpt-5-codex", ModelPricing::new(1.25, 10.00, 0.125, 1.25)),
    ("gpt-5", ModelPricing::new(1.25, 10.00, 0.125, 1.25)),
    ("gpt-4.1-nano", ModelPricing::new(0.10, 0.40, 0.025, 0.10)),
    ("gpt-4.1-mini", ModelPricing::new(0.40, 1.60, 0.10, 0.40)),
    ("gpt-4.1", ModelPricing::new(2.00, 8.00, 0.50, 2.00)),
    ("gpt-4o-mini", ModelPricing::new(0.15, 0.60, 0.075, 0.15)),
    ("gpt-4o", ModelPricing::new(2.50, 10.00, 1.25, 2.50)),
    ("gpt-4-turbo", ModelPricing::simple(10.00, 30.00)),
    ("gpt-3.5-turbo", ModelPricing::simple(0.50, 1.50)),
    ("o4-mini", ModelPricing::new(1.10, 4.40, 0.275, 1.10)),
    ("o3-pro", ModelPricing::new(20.00, 80.00, 5.00, 20.00)),
    ("o3-mini", ModelPricing::new(1.10, 4.40, 0.275, 1.10)),
    ("o3", ModelPricing::new(2.00, 8.00, 0.50, 2.00)),
    ("o1-pro", ModelPricing::simple(150.00, 600.00)),
    ("o1-mini", ModelPricing::new(1.10, 4.40, 0.55, 1.10)),
    ("o1", ModelPricing::new(15.00, 60.00, 7.50, 15.00)),
    // ── Google Gemini ──────────────────────────────────────────────────────────
    ("gemini-3-pro", ModelPricing::new(2.00, 12.00, 0.20, 2.00)),
    ("gemini-3-flash", ModelPricing::new(0.50, 3.00, 0.05, 0.50)),
    (
        "gemini-2.5-pro",
        ModelPricing::new(1.25, 10.00, 0.3125, 1.25),
    ),
    (
        "gemini-2.5-flash-lite",
        ModelPricing::new(0.10, 0.40, 0.025, 0.10),
    ),
    (
        "gemini-2.5-flash",
        ModelPricing::new(0.30, 2.50, 0.075, 0.30),
    ),
    (
        "gemini-2.0-flash-lite",
        ModelPricing::new(0.075, 0.30, 0.01875, 0.075),
    ),
    (
        "gemini-2.0-flash",
        ModelPricing::new(0.10, 0.40, 0.025, 0.10),
    ),
    (
        "gemini-1.5-pro",
        ModelPricing::new(1.25, 5.00, 0.3125, 1.25),
    ),
    (
        "gemini-1.5-flash",
        ModelPricing::new(0.075, 0.30, 0.01875, 0.075),
    ),
    // ── DeepSeek ───────────────────────────────────────────────────────────────
    ("deepseek-r1", ModelPricing::new(0.55, 2.19, 0.14, 0.55)),
    (
        "deepseek-reasoner",
        ModelPricing::new(0.55, 2.19, 0.14, 0.55),
    ),
    ("deepseek-v3", ModelPricing::new(0.27, 1.10, 0.07, 0.27)),
    ("deepseek-chat", ModelPricing::new(0.27, 1.10, 0.07, 0.27)),
    ("deepseek-coder", ModelPricing::new(0.14, 0.28, 0.035, 0.14)),
    // ── Qwen (Alibaba / DashScope) ─────────────────────────────────────────────
    ("qwen3-coder", ModelPricing::new(0.30, 1.20, 0.075, 0.30)),
    ("qwen-2.5-coder", ModelPricing::simple(0.20, 0.60)),
    ("qwen2.5-coder", ModelPricing::simple(0.20, 0.60)),
    ("qwen3-max", ModelPricing::simple(1.20, 6.00)),
    ("qwen-max", ModelPricing::simple(1.20, 6.00)),
    ("qwen3-235b", ModelPricing::simple(0.70, 2.80)),
    ("qwen3-32b", ModelPricing::simple(0.20, 0.60)),
    ("qwen-plus", ModelPricing::simple(0.40, 1.20)),
    ("qwen-turbo", ModelPricing::simple(0.05, 0.20)),
    ("qwen-flash", ModelPricing::simple(0.05, 0.20)),
    ("qwq-32b", ModelPricing::simple(0.20, 0.60)),
    // ── xAI Grok ───────────────────────────────────────────────────────────────
    ("grok-4-fast", ModelPricing::new(0.20, 0.50, 0.05, 0.20)),
    ("grok-4", ModelPricing::new(3.00, 15.00, 0.75, 3.00)),
    ("grok-3-mini", ModelPricing::new(0.30, 0.50, 0.075, 0.30)),
    ("grok-3", ModelPricing::new(3.00, 15.00, 0.75, 3.00)),
    ("grok-2", ModelPricing::simple(2.00, 10.00)),
    // ── Meta Llama ─────────────────────────────────────────────────────────────
    ("llama-4-maverick", ModelPricing::simple(0.20, 0.60)),
    ("llama-4-scout", ModelPricing::simple(0.10, 0.30)),
    ("llama-3.3-70b", ModelPricing::simple(0.59, 0.79)),
    ("llama-3.1-405b", ModelPricing::simple(3.00, 3.00)),
    ("llama-3.1-70b", ModelPricing::simple(0.59, 0.79)),
    ("llama-3.1-8b", ModelPricing::simple(0.06, 0.06)),
    ("llama-3.2-3b", ModelPricing::simple(0.04, 0.04)),
    // ── Mistral ────────────────────────────────────────────────────────────────
    ("mistral-large", ModelPricing::simple(2.00, 6.00)),
    ("mistral-medium", ModelPricing::simple(0.40, 2.00)),
    ("mistral-small", ModelPricing::simple(0.10, 0.30)),
    ("ministral", ModelPricing::simple(0.10, 0.10)),
    ("codestral", ModelPricing::simple(0.30, 0.90)),
    ("devstral", ModelPricing::simple(0.30, 0.90)),
    ("pixtral-large", ModelPricing::simple(2.00, 6.00)),
    ("pixtral", ModelPricing::simple(0.15, 0.15)),
    // ── Moonshot Kimi ──────────────────────────────────────────────────────────
    ("kimi-k2", ModelPricing::new(0.60, 2.50, 0.15, 0.60)),
    ("moonshot-v1", ModelPricing::simple(0.84, 0.84)),
    // ── Zhipu GLM ──────────────────────────────────────────────────────────────
    ("glm-4.6", ModelPricing::new(0.60, 2.20, 0.11, 0.60)),
    ("glm-4.5-air", ModelPricing::new(0.15, 0.60, 0.03, 0.15)),
    ("glm-4.5", ModelPricing::new(0.60, 2.20, 0.11, 0.60)),
    ("glm-4-plus", ModelPricing::simple(0.70, 0.70)),
    ("glm-4-flash", ModelPricing::simple(0.05, 0.05)),
    ("glm-4-air", ModelPricing::simple(0.10, 0.30)),
    // ── MiniMax ────────────────────────────────────────────────────────────────
    ("minimax-m2", ModelPricing::new(0.30, 1.20, 0.075, 0.30)),
    ("minimax-m1", ModelPricing::new(0.40, 2.20, 0.10, 0.40)),
    ("minimax-01", ModelPricing::simple(0.20, 1.10)),
    ("abab", ModelPricing::simple(0.20, 1.10)),
];

/// Look up pricing for a model string (automatically normalizing provider prefixes and thinking suffixes).
///
/// Falls back to a tier-based heuristic when a model is not in the built-in table.
pub fn lookup_model_pricing(model: &str) -> ModelPricing {
    let spec = parse_model_spec(model);
    let provider_lower = spec
        .provider
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    // Local providers (ollama, lmstudio, vllm, llamacpp) have zero API cost.
    if matches!(
        provider_lower.as_str(),
        "ollama" | "lmstudio" | "lm-studio" | "vllm" | "llamacpp" | "llama-cpp" | "local"
    ) {
        return ModelPricing::FREE;
    }

    let cleaned = spec.model.trim().to_ascii_lowercase();

    // OpenRouter / provider free tier suffix (e.g. `deepseek/deepseek-r1:free`)
    if cleaned.ends_with(":free") {
        return ModelPricing::FREE;
    }

    // Strip any remaining org/namespace prefix (e.g. `anthropic/claude-opus-4-6` -> `claude-opus-4-6`)
    let bare = cleaned.rsplit('/').next().unwrap_or(&cleaned);

    // Strip OpenRouter routing tags like `:nitro`, `:exacto`, `:thinking`
    let normalized = bare.split(':').next().unwrap_or(bare);

    for &(pattern, pricing) in PRICING_TABLE {
        if normalized.contains(pattern) {
            return pricing;
        }
    }

    // Fallback heuristic based on common model tier/size naming conventions
    if normalized.contains("nano")
        || normalized.contains("lite")
        || normalized.contains("mini")
        || normalized.contains("flash")
        || normalized.contains("haiku")
        || normalized.contains("small")
        || normalized.contains("turbo")
        || normalized.contains("3b")
        || normalized.contains("7b")
        || normalized.contains("8b")
    {
        ModelPricing::simple(0.15, 0.60)
    } else if normalized.contains("opus")
        || normalized.contains("ultra")
        || normalized.contains("405b")
        || normalized.contains("-pro")
    {
        ModelPricing::simple(5.00, 15.00)
    } else {
        // Mid-tier default fallback ($1.00 / $3.00 per 1M tokens)
        ModelPricing::simple(1.00, 3.00)
    }
}

/// Estimate total request cost in USD for the given `model` and `TokenUsage`.
///
/// `reasoning_tokens` are billed at the output token rate; callers should keep `output_tokens`
/// and `reasoning_tokens` disjoint to avoid double-counting.
pub fn estimate_cost_usd(model: &str, usage: &TokenUsage) -> f64 {
    let pricing = lookup_model_pricing(model);
    let input_cost = usage.input_tokens as f64 * pricing.input_per_million;
    let output_cost = usage.output_tokens.saturating_add(usage.reasoning_tokens) as f64
        * pricing.output_per_million;
    let cache_read_cost = usage.cache_read_tokens as f64 * pricing.cache_read_per_million;
    let cache_write_cost = usage.cache_write_tokens as f64 * pricing.cache_write_per_million;

    (input_cost + output_cost + cache_read_cost + cache_write_cost) / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn calculates_claude_with_cache_and_thinking_suffix() {
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cache_read_tokens: 2_000_000,
            cache_write_tokens: 1_000_000,
            reasoning_tokens: 500_000,
            total_tokens: 5_000_000,
        };

        // claude-sonnet-4-6: $3 in, $15 out, $0.30 cache_read, $3.75 cache_write
        // 1M * 3 + (0.5M + 0.5M) * 15 + 2M * 0.30 + 1M * 3.75 = 3 + 15 + 0.60 + 3.75 = 22.35
        let cost = estimate_cost_usd("anthropic,claude-sonnet-4-6(high)", &usage);
        assert!(approx_eq(cost, 22.35), "cost={cost}");
    }

    #[test]
    fn calculates_major_families_and_free_models() {
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..Default::default()
        };

        assert!(approx_eq(estimate_cost_usd("gpt-4o-mini", &usage), 0.75));
        assert!(approx_eq(estimate_cost_usd("openai/gpt-4o", &usage), 12.50));
        assert!(approx_eq(
            estimate_cost_usd("google/gemini-2.5-pro(16384)", &usage),
            11.25
        ));
        assert!(approx_eq(
            estimate_cost_usd("deepseek/deepseek-r1", &usage),
            2.74
        ));
        assert!(approx_eq(
            estimate_cost_usd("openrouter,deepseek/deepseek-r1:free", &usage),
            0.0
        ));
        assert!(approx_eq(
            estimate_cost_usd("ollama/llama-3.3-70b", &usage),
            0.0
        ));
        assert!(approx_eq(estimate_cost_usd("kimi-k2", &usage), 3.10));
        assert!(approx_eq(estimate_cost_usd("glm-4.5", &usage), 2.80));
        assert!(approx_eq(estimate_cost_usd("minimax-m1", &usage), 2.60));
        assert!(approx_eq(estimate_cost_usd("grok-3-mini", &usage), 0.80));
        assert!(approx_eq(estimate_cost_usd("mistral-large", &usage), 8.00));
    }

    #[test]
    fn fallback_heuristic_for_unknown_models() {
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..Default::default()
        };
        assert!(approx_eq(
            estimate_cost_usd("acme-small-mini-v1", &usage),
            0.75
        ));
        assert!(approx_eq(estimate_cost_usd("acme-ultra-v9", &usage), 20.00));
        assert!(approx_eq(
            estimate_cost_usd("acme-general-v2", &usage),
            4.00
        ));
    }
}
