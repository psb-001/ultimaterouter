//! Built-in **Presets & Profile Templates** unifying `claude-code-router` hybrid coding
//! presets and `OmniRoute`'s 6 Mode Packs.
//!
//! Each preset returns a complete [`PresetDefinition`] containing ready-to-apply
//! [`ScenarioRoutingConfig`], multi-target [`ComboConfig`] definitions, optional
//! [`RoutingRule`] entries, and tuned [`ResilienceConfig`] settings.

use serde::{Deserialize, Serialize};
use ur_core::{
    ComboConfig, ComboStrategy, ComboTarget, DEFAULT_LONG_CONTEXT_THRESHOLD, PresetDefinition,
    ResilienceConfig, RewriteOp, RoutingRule, RuleCondition, RuleMatchKind, RuleOperator,
    ScenarioRoutingConfig, TokenSaverMode, UltimateConfig, UrError, UrResult,
};

/// Number of built-in routing presets shipped with Ultimate Router.
pub const BUILTIN_PRESET_COUNT: usize = 10;

/// OmniRoute-compatible 16-factor Auto-Combo scoring weights for Mode Pack presets.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModePackWeights {
    pub health: f64,
    pub quota: f64,
    pub cost_inv: f64,
    pub latency_inv: f64,
    pub task_fit: f64,
    pub stability: f64,
    pub tier_priority: f64,
    pub tier_affinity: f64,
    pub specificity_match: f64,
    pub context_affinity: f64,
    pub session_availability: f64,
    pub connection_density: f64,
    pub quality: f64,
    pub reliability: f64,
    pub cache_affinity: f64,
    pub reset_window_affinity: f64,
}

impl ModePackWeights {
    /// Sum of all 16 factor weights (approximately `1.0`).
    pub fn total_weight(&self) -> f64 {
        self.health
            + self.quota
            + self.cost_inv
            + self.latency_inv
            + self.task_fit
            + self.stability
            + self.tier_priority
            + self.tier_affinity
            + self.specificity_match
            + self.context_affinity
            + self.session_availability
            + self.connection_density
            + self.quality
            + self.reliability
            + self.cache_affinity
            + self.reset_window_affinity
    }
}

/// Return all 10 built-in presets (6 Mode Packs + 4 curated hybrid/multi-account/local templates).
pub fn builtin_presets() -> Vec<PresetDefinition> {
    vec![
        preset_ship_fast(),
        preset_cost_saver(),
        preset_quality_first(),
        preset_offline_friendly(),
        preset_reliability_first(),
        preset_free_tier_max(),
        preset_claude_hybrid_deepseek(),
        preset_claude_hybrid_gemini(),
        preset_codex_multi_account(),
        preset_local_ollama_privacy(),
    ]
}

/// Look up a built-in preset by canonical ID (case-insensitive, underscores normalized to hyphens).
pub fn find_preset(id: &str) -> Option<PresetDefinition> {
    let normalized = id.trim().to_ascii_lowercase().replace('_', "-");
    builtin_presets()
        .into_iter()
        .find(|preset| preset.id == normalized)
}

/// Return the OmniRoute 16-factor scoring weights for the 6 Mode Pack presets.
pub fn mode_pack_weights(preset_id: &str) -> Option<ModePackWeights> {
    let normalized = preset_id.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        "ship-fast" => Some(ModePackWeights {
            health: 0.2667,
            quota: 0.1133,
            cost_inv: 0.0276,
            latency_inv: 0.3048,
            task_fit: 0.0952,
            stability: 0.0000,
            tier_priority: 0.0376,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0095,
            session_availability: 0.0476,
            connection_density: 0.0476,
            quality: 0.0200,
            reliability: 0.0300,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.0000,
        }),
        "cost-saver" => Some(ModePackWeights {
            health: 0.1810,
            quota: 0.1133,
            cost_inv: 0.3324,
            latency_inv: 0.0476,
            task_fit: 0.0952,
            stability: 0.0476,
            tier_priority: 0.0376,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0000,
            session_availability: 0.0476,
            connection_density: 0.0476,
            quality: 0.0200,
            reliability: 0.0300,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.0000,
        }),
        "quality-first" => Some(ModePackWeights {
            health: 0.1714,
            quota: 0.0752,
            cost_inv: 0.0276,
            latency_inv: 0.0476,
            task_fit: 0.3524,
            stability: 0.1429,
            tier_priority: 0.0276,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0000,
            session_availability: 0.0476,
            connection_density: 0.0476,
            quality: 0.0300,
            reliability: 0.0300,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.0000,
        }),
        "offline-friendly" => Some(ModePackWeights {
            health: 0.2667,
            quota: 0.3324,
            cost_inv: 0.0752,
            latency_inv: 0.0476,
            task_fit: 0.0000,
            stability: 0.0952,
            tier_priority: 0.0376,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0000,
            session_availability: 0.0476,
            connection_density: 0.0476,
            quality: 0.0200,
            reliability: 0.0300,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.0000,
        }),
        "reliability-first" => Some(ModePackWeights {
            health: 0.3524,
            quota: 0.1133,
            cost_inv: 0.0181,
            latency_inv: 0.0476,
            task_fit: 0.0952,
            stability: 0.1905,
            tier_priority: 0.0276,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0000,
            session_availability: 0.0476,
            connection_density: 0.0476,
            quality: 0.0200,
            reliability: 0.0400,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.0000,
        }),
        "free-tier-max" => Some(ModePackWeights {
            health: 0.1500,
            quota: 0.2600,
            cost_inv: 0.2400,
            latency_inv: 0.0400,
            task_fit: 0.0400,
            stability: 0.0300,
            tier_priority: 0.0200,
            tier_affinity: 0.0000,
            specificity_match: 0.0000,
            context_affinity: 0.0000,
            session_availability: 0.0400,
            connection_density: 0.0400,
            quality: 0.0200,
            reliability: 0.0200,
            cache_affinity: 0.0000,
            reset_window_affinity: 0.1000,
        }),
        _ => None,
    }
}

/// Apply a built-in preset directly onto an [`UltimateConfig`], updating scenario routing,
/// upserting its combos and rules by ID, and applying its resilience tuning.
pub fn apply_preset_to_config(
    config: &mut UltimateConfig,
    preset_id: &str,
) -> UrResult<PresetDefinition> {
    let preset = find_preset(preset_id)
        .ok_or_else(|| UrError::validation(format!("unknown preset: '{preset_id}'")))?;

    config.scenarios = preset.scenarios.clone();

    for combo in &preset.combos {
        if let Some(existing) = config.combos.iter_mut().find(|c| c.id == combo.id) {
            *existing = combo.clone();
        } else {
            config.combos.push(combo.clone());
        }
    }

    for rule in &preset.rules {
        if let Some(existing) = config.rules.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule.clone();
        } else {
            config.rules.push(rule.clone());
        }
    }

    if let Some(ref resilience) = preset.resilience {
        config.resilience = resilience.clone();
    }

    Ok(preset)
}

fn target(spec: &str, priority: i32, weight: u32) -> ComboTarget {
    ComboTarget {
        target: spec.to_string(),
        account_id: None,
        model: None,
        weight,
        priority,
        enabled: true,
        role: None,
    }
}

// ── 6 OmniRoute Mode Packs ─────────────────────────────────────────────────────

fn preset_ship_fast() -> PresetDefinition {
    PresetDefinition {
        id: "ship-fast".into(),
        name: "Ship Fast".into(),
        description: "Ultra-low latency routing favoring fast frontier & flash models with latency-first combo selection for rapid coding loops.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "speed".into(), "latency".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/ship-fast-primary".into()),
            background: Some("groq,llama-3.3-70b-versatile".into()),
            think: Some("anthropic,claude-sonnet-4-6(medium)".into()),
            long_context: Some("google,gemini-2.5-flash".into()),
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: Some("google,gemini-2.5-flash".into()),
            image: Some("google,gemini-2.5-flash".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![ComboConfig {
            id: "ship-fast-primary".into(),
            name: "Ship Fast Primary".into(),
            strategy: ComboStrategy::Latency,
            targets: vec![
                target("anthropic,claude-sonnet-4-6", 10, 3),
                target("openai,gpt-4.1-mini", 20, 2),
                target("google,gemini-2.5-flash", 30, 2),
                target("groq,llama-3.3-70b-versatile", 40, 1),
            ],
            judge_model: None,
            sticky_limit: 0,
            max_retries: 2,
            enabled: true,
        }],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 4,
            circuit_breaker_reset_secs: 30,
            cooldown_base_secs: 3,
            cooldown_max_secs: 120,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Lite,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_cost_saver() -> PresetDefinition {
    PresetDefinition {
        id: "cost-saver".into(),
        name: "Cost Saver".into(),
        description: "Minimizes API spend using cost-optimized DeepSeek/Flash/Haiku tiers paired with RTK prompt token compression.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "budget".into(), "cost-optimized".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/cost-saver-pool".into()),
            background: Some("google,gemini-2.5-flash-lite".into()),
            think: Some("deepseek,deepseek-reasoner".into()),
            long_context: Some("google,gemini-2.5-flash".into()),
            long_context_threshold: 45_000,
            web_search: Some("google,gemini-2.5-flash-lite".into()),
            image: Some("google,gemini-2.5-flash".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![ComboConfig {
            id: "cost-saver-pool".into(),
            name: "Cost Saver Pool".into(),
            strategy: ComboStrategy::CostOptimized,
            targets: vec![
                target("deepseek,deepseek-chat", 10, 4),
                target("google,gemini-2.5-flash", 20, 3),
                target("openai,gpt-5-mini", 30, 2),
                target("anthropic,claude-haiku-4-5", 40, 1),
            ],
            judge_model: None,
            sticky_limit: 5,
            max_retries: 3,
            enabled: true,
        }],
        rules: vec![RoutingRule {
            id: "cost-saver-haiku-subagents".into(),
            name: "Route Haiku / Subagent Calls to Flash Lite".into(),
            enabled: true,
            priority: 20,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: vec![],
            model_prefix: Some("claude-haiku".into()),
            script: None,
            target: "google,gemini-2.5-flash-lite".into(),
            fallback_targets: vec!["deepseek,deepseek-chat".into()],
            rewrite_ops: vec![],
        }],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Rtk,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_quality_first() -> PresetDefinition {
    PresetDefinition {
        id: "quality-first".into(),
        name: "Quality First".into(),
        description: "Prioritizes frontier accuracy and deep reasoning with Claude Opus 4.6, GPT-5, and Gemini 2.5 Pro with zero lossy compression.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "frontier".into(), "quality".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/quality-frontier".into()),
            background: Some("anthropic,claude-sonnet-4-6".into()),
            think: Some("combo/quality-reasoning".into()),
            long_context: Some("google,gemini-2.5-pro".into()),
            long_context_threshold: 80_000,
            web_search: Some("perplexity,sonar-pro".into()),
            image: Some("anthropic,claude-opus-4-6".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "quality-frontier".into(),
                name: "Frontier Coding Pool".into(),
                strategy: ComboStrategy::Priority,
                targets: vec![
                    target("anthropic,claude-sonnet-4-6", 10, 3),
                    target("anthropic,claude-opus-4-6", 20, 2),
                    target("openai,gpt-5", 30, 2),
                    target("google,gemini-2.5-pro", 40, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            },
            ComboConfig {
                id: "quality-reasoning".into(),
                name: "Deep Reasoning Pool".into(),
                strategy: ComboStrategy::Priority,
                targets: vec![
                    target("anthropic,claude-opus-4-6(high)", 10, 3),
                    target("openai,o3(high)", 20, 2),
                    target("google,gemini-2.5-pro(16384)", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Off,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_offline_friendly() -> PresetDefinition {
    PresetDefinition {
        id: "offline-friendly".into(),
        name: "Offline Friendly".into(),
        description: "Local-first routing using Ollama and LM Studio with automatic cloud failover whenever internet connectivity is available.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "local-first".into(), "offline".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/offline-primary".into()),
            background: Some("ollama,qwen2.5-coder:7b".into()),
            think: Some("combo/offline-reasoning".into()),
            long_context: Some("ollama,qwen2.5-coder:32b".into()),
            long_context_threshold: 32_000,
            web_search: Some("google,gemini-2.5-flash".into()),
            image: Some("ollama,llama3.2-vision:11b".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "offline-primary".into(),
                name: "Local First + Cloud Fallback".into(),
                strategy: ComboStrategy::Fallback,
                targets: vec![
                    target("ollama,qwen2.5-coder:32b", 10, 4),
                    target("lmstudio,qwen2.5-coder-32b-instruct", 20, 3),
                    target("deepseek,deepseek-chat", 30, 1),
                    target("anthropic,claude-sonnet-4-6", 40, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            },
            ComboConfig {
                id: "offline-reasoning".into(),
                name: "Local Reasoning + Cloud Fallback".into(),
                strategy: ComboStrategy::Fallback,
                targets: vec![
                    target("ollama,deepseek-r1:32b", 10, 3),
                    target("deepseek,deepseek-reasoner", 20, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 2,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 2,
            circuit_breaker_reset_secs: 15,
            cooldown_base_secs: 2,
            cooldown_max_secs: 60,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Lite,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_reliability_first() -> PresetDefinition {
    PresetDefinition {
        id: "reliability-first".into(),
        name: "Reliability First".into(),
        description: "High-availability multi-provider routing using Last Known Good Provider (LKGP) failover across Anthropic, OpenAI, Gemini, and OpenRouter.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "ha".into(), "failover".into(), "lkgp".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/ha-lkgp-primary".into()),
            background: Some("combo/ha-fast-pool".into()),
            think: Some("combo/ha-reasoning-pool".into()),
            long_context: Some("google,gemini-2.5-pro".into()),
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: Some("google,gemini-2.5-flash".into()),
            image: Some("anthropic,claude-sonnet-4-6".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "ha-lkgp-primary".into(),
                name: "HA LKGP Primary".into(),
                strategy: ComboStrategy::Lkgp,
                targets: vec![
                    target("anthropic,claude-sonnet-4-6", 10, 3),
                    target("openrouter,anthropic/claude-sonnet-4-6", 20, 3),
                    target("openai,gpt-5", 30, 2),
                    target("google,gemini-2.5-pro", 40, 2),
                    target("deepseek,deepseek-chat", 50, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 5,
                enabled: true,
            },
            ComboConfig {
                id: "ha-fast-pool".into(),
                name: "HA Fast Pool".into(),
                strategy: ComboStrategy::P2c,
                targets: vec![
                    target("anthropic,claude-haiku-4-5", 10, 2),
                    target("google,gemini-2.5-flash", 20, 2),
                    target("openai,gpt-4.1-mini", 30, 2),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 4,
                enabled: true,
            },
            ComboConfig {
                id: "ha-reasoning-pool".into(),
                name: "HA Reasoning Pool".into(),
                strategy: ComboStrategy::Priority,
                targets: vec![
                    target("anthropic,claude-opus-4-6(high)", 10, 2),
                    target("openai,o3(high)", 20, 2),
                    target("deepseek,deepseek-reasoner", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 4,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 3,
            circuit_breaker_reset_secs: 45,
            cooldown_base_secs: 3,
            cooldown_max_secs: 180,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Off,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_free_tier_max() -> PresetDefinition {
    PresetDefinition {
        id: "free-tier-max".into(),
        name: "Free Tier Max".into(),
        description: "Harvests zero-cost daily & rolling quota windows across Gemini CLI, OpenRouter free, Groq, Cerebras, NVIDIA NIM, and GitHub Models using reset-aware rotation.".into(),
        category: "mode-pack".into(),
        tags: vec!["mode-pack".into(), "free-tier".into(), "quota-harvesting".into(), "omniroute".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/free-tier-harvest".into()),
            background: Some("groq,llama-3.3-70b-versatile".into()),
            think: Some("combo/free-tier-reasoning".into()),
            long_context: Some("gemini-cli,gemini-2.5-pro".into()),
            long_context_threshold: 50_000,
            web_search: Some("gemini,gemini-2.5-flash".into()),
            image: Some("gemini,gemini-2.5-flash".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "free-tier-harvest".into(),
                name: "Free Tier Reset-Aware Pool".into(),
                strategy: ComboStrategy::ResetAware,
                targets: vec![
                    target("gemini-cli,gemini-2.5-pro", 10, 3),
                    target("gemini,gemini-2.5-flash", 20, 3),
                    target("openrouter,deepseek/deepseek-chat-v3-0324:free", 30, 2),
                    target("groq,llama-3.3-70b-versatile", 40, 2),
                    target("cerebras,qwen-3-32b", 50, 2),
                    target("nvidia,qwen/qwen2.5-coder-32b-instruct", 60, 1),
                ],
                judge_model: None,
                sticky_limit: 10,
                max_retries: 5,
                enabled: true,
            },
            ComboConfig {
                id: "free-tier-reasoning".into(),
                name: "Free Tier Reasoning Pool".into(),
                strategy: ComboStrategy::QuotaWeighted,
                targets: vec![
                    target("gemini-cli,gemini-2.5-pro(high)", 10, 3),
                    target("openrouter,deepseek/deepseek-r1:free", 20, 2),
                    target("nvidia,deepseek-ai/deepseek-r1", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 5,
                max_retries: 4,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 4,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 10,
            cooldown_max_secs: 600,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Rtk,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

// ── Curated CCR & Specialized Presets ──────────────────────────────────────────

fn preset_claude_hybrid_deepseek() -> PresetDefinition {
    PresetDefinition {
        id: "claude-hybrid-deepseek".into(),
        name: "Claude Hybrid + DeepSeek".into(),
        description: "Classic Claude Code Router hybrid setup: DeepSeek V3 for daily coding & background tasks, DeepSeek R1 / Opus for thinking, and Gemini 2.5 Pro for 60K+ long context.".into(),
        category: "coding-hybrid".into(),
        tags: vec!["claude-code".into(), "deepseek".into(), "hybrid".into(), "ccr".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/claude-deepseek-default".into()),
            background: Some("deepseek,deepseek-chat".into()),
            think: Some("combo/claude-deepseek-think".into()),
            long_context: Some("google,gemini-2.5-pro".into()),
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: Some("google,gemini-2.5-flash".into()),
            image: Some("anthropic,claude-sonnet-4-6".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "claude-deepseek-default".into(),
                name: "DeepSeek Primary + Claude Fallback".into(),
                strategy: ComboStrategy::Priority,
                targets: vec![
                    target("deepseek,deepseek-chat", 10, 4),
                    target("anthropic,claude-sonnet-4-6", 20, 1),
                    target("openrouter,deepseek/deepseek-chat", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            },
            ComboConfig {
                id: "claude-deepseek-think".into(),
                name: "DeepSeek R1 + Claude Opus Think".into(),
                strategy: ComboStrategy::Priority,
                targets: vec![
                    target("deepseek,deepseek-reasoner", 10, 3),
                    target("anthropic,claude-opus-4-6(high)", 20, 1),
                ],
                judge_model: None,
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::CcrTrim,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_claude_hybrid_gemini() -> PresetDefinition {
    PresetDefinition {
        id: "claude-hybrid-gemini".into(),
        name: "Claude Hybrid + Gemini".into(),
        description: "Claude Sonnet 4.6 default & Opus 4.6 thinking paired with Gemini 2.5 Flash background tasks and Gemini 2.5 Pro 1M-token long-context & multimodal offload.".into(),
        category: "coding-hybrid".into(),
        tags: vec!["claude-code".into(), "gemini".into(), "long-context".into(), "ccr".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/claude-gemini-default".into()),
            background: Some("google,gemini-2.5-flash".into()),
            think: Some("anthropic,claude-opus-4-6(high)".into()),
            long_context: Some("google,gemini-2.5-pro".into()),
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: Some("google,gemini-2.5-flash".into()),
            image: Some("google,gemini-2.5-pro".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![ComboConfig {
            id: "claude-gemini-default".into(),
            name: "Claude Sonnet + Gemini Fallback".into(),
            strategy: ComboStrategy::Priority,
            targets: vec![
                target("anthropic,claude-sonnet-4-6", 10, 4),
                target("google,gemini-2.5-pro", 20, 2),
                target("google,gemini-2.5-flash", 30, 1),
            ],
            judge_model: None,
            sticky_limit: 0,
            max_retries: 3,
            enabled: true,
        }],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Off,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_codex_multi_account() -> PresetDefinition {
    PresetDefinition {
        id: "codex-multi-account".into(),
        name: "Codex Multi-Account Pool".into(),
        description: "Quota-weighted multi-account rotation across OpenAI Codex OAuth accounts with automatic failover to OpenAI API and Claude Sonnet.".into(),
        category: "multi-account".into(),
        tags: vec!["codex".into(), "openai".into(), "oauth".into(), "quota-rotation".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/codex-rotation-pool".into()),
            background: Some("openai,gpt-5-mini".into()),
            think: Some("combo/codex-reasoning-pool".into()),
            long_context: Some("google,gemini-2.5-pro".into()),
            long_context_threshold: 100_000,
            web_search: Some("openai,gpt-5-mini".into()),
            image: Some("openai,gpt-5".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![
            ComboConfig {
                id: "codex-rotation-pool".into(),
                name: "Codex Quota-Weighted Rotation".into(),
                strategy: ComboStrategy::QuotaWeighted,
                targets: vec![
                    target("codex,gpt-5-codex", 10, 4),
                    target("openai,gpt-5-codex", 20, 2),
                    target("anthropic,claude-sonnet-4-6", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 8,
                max_retries: 4,
                enabled: true,
            },
            ComboConfig {
                id: "codex-reasoning-pool".into(),
                name: "Codex High-Reasoning Pool".into(),
                strategy: ComboStrategy::ResetWindow,
                targets: vec![
                    target("codex,gpt-5-codex(high)", 10, 3),
                    target("openai,o3(high)", 20, 2),
                    target("anthropic,claude-opus-4-6(high)", 30, 1),
                ],
                judge_model: None,
                sticky_limit: 4,
                max_retries: 4,
                enabled: true,
            },
        ],
        rules: vec![],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 6,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Off,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}

fn preset_local_ollama_privacy() -> PresetDefinition {
    PresetDefinition {
        id: "local-ollama-privacy".into(),
        name: "Local Ollama Privacy".into(),
        description: "100% air-gapped local inference via Ollama with zero cloud egress, PII redaction, and prompt-injection protection enabled.".into(),
        category: "privacy-local".into(),
        tags: vec!["local".into(), "ollama".into(), "privacy".into(), "air-gapped".into()],
        scenarios: ScenarioRoutingConfig {
            default: Some("combo/local-ollama-coders".into()),
            background: Some("ollama,qwen2.5-coder:7b".into()),
            think: Some("ollama,deepseek-r1:32b".into()),
            long_context: Some("ollama,qwen2.5-coder:32b".into()),
            long_context_threshold: 24_000,
            web_search: None,
            image: Some("ollama,llama3.2-vision:11b".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        combos: vec![ComboConfig {
            id: "local-ollama-coders".into(),
            name: "Local Ollama Coding Pool".into(),
            strategy: ComboStrategy::Priority,
            targets: vec![
                target("ollama,qwen2.5-coder:32b", 10, 3),
                target("ollama,qwen2.5-coder:14b", 20, 2),
                target("ollama,llama3.3:70b", 30, 1),
            ],
            judge_model: None,
            sticky_limit: 0,
            max_retries: 2,
            enabled: true,
        }],
        rules: vec![RoutingRule {
            id: "local-privacy-force-ollama".into(),
            name: "Keep All Large Requests on Local Ollama".into(),
            enabled: true,
            priority: 10,
            match_kind: RuleMatchKind::Condition,
            conditions: vec![RuleCondition {
                field: "request.tokenCount".into(),
                operator: RuleOperator::Gt,
                value: serde_json::json!(24_000),
                case_insensitive: false,
            }],
            model_prefix: None,
            script: None,
            target: "ollama,qwen2.5-coder:32b".into(),
            fallback_targets: vec!["ollama,qwen2.5-coder:14b".into()],
            rewrite_ops: vec![RewriteOp::SetHeader {
                name: "x-ur-privacy-mode".into(),
                value: "local-only".into(),
            }],
        }],
        resilience: Some(ResilienceConfig {
            circuit_breaker_failure_threshold: 2,
            circuit_breaker_reset_secs: 15,
            cooldown_base_secs: 2,
            cooldown_max_secs: 30,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Lite,
            pii_redaction_enabled: true,
            prompt_injection_guard: true,
            cache_control_anchoring: false,
        }),
        author: Some("Ultimate Router".into()),
        version: "1.0.0".into(),
    }
}
