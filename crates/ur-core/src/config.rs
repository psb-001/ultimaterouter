//! Complete configuration schema, environment variable interpolation,
//! Claude Code Router (CCR v1/v2/v3) migration, and default filesystem paths for Ultimate Router.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{UrError, UrResult};
use crate::protocol::WireFormat;

/// Current configuration schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Default host binding for the Ultimate Router gateway.
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// Default port for the Ultimate Router gateway (matching CCR convention).
pub const DEFAULT_PORT: u16 = 3456;

/// Default upstream HTTP timeout (10 minutes, matching CCR).
pub const DEFAULT_API_TIMEOUT_MS: u64 = 600_000;

/// Default token threshold for automatic `long_context` scenario routing.
pub const DEFAULT_LONG_CONTEXT_THRESHOLD: u64 = 60_000;

// ── Default Paths ──────────────────────────────────────────────────────────────

/// Root data directory for Ultimate Router (`~/.ultimate-router`, overridable via `ULTIMATE_ROUTER_HOME`).
pub fn data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("ULTIMATE_ROUTER_HOME") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ultimate-router")
}

/// Default configuration file path (`~/.ultimate-router/config.json`).
pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// Default SQLite database path (`~/.ultimate-router/ultimate-router.db`).
pub fn db_path() -> PathBuf {
    data_dir().join("ultimate-router.db")
}

/// Platform-native background service definition file path.
pub fn service_file_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir()
            .unwrap_or_else(data_dir)
            .join("Library")
            .join("LaunchAgents")
            .join("com.ultimaterouter.gateway.plist")
    }
    #[cfg(target_os = "linux")]
    {
        dirs::config_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(data_dir).join(".config"))
            .join("systemd")
            .join("user")
            .join("ultimate-router.service")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        data_dir().join("ultimate-router.service")
    }
}

// ── Top-Level Configuration ────────────────────────────────────────────────────

/// Complete Ultimate Router configuration document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UltimateConfig {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub providers: Vec<ProviderAccountConfig>,
    #[serde(default)]
    pub scenarios: ScenarioRoutingConfig,
    #[serde(default)]
    pub rules: Vec<RoutingRule>,
    #[serde(default)]
    pub combos: Vec<ComboConfig>,
    #[serde(default)]
    pub resilience: ResilienceConfig,
    #[serde(default)]
    pub profiles: Vec<ProfileConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile_id: Option<String>,
    #[serde(default)]
    pub virtual_models: VirtualModelsConfig,
    #[serde(default)]
    pub api_keys: Vec<ApiKeyPolicy>,
    #[serde(default)]
    pub ui: UiConfig,
}

impl Default for UltimateConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_SCHEMA_VERSION,
            server: ServerConfig::default(),
            providers: Vec::new(),
            scenarios: ScenarioRoutingConfig::default(),
            rules: Vec::new(),
            combos: Vec::new(),
            resilience: ResilienceConfig::default(),
            profiles: Vec::new(),
            active_profile_id: None,
            virtual_models: VirtualModelsConfig::default(),
            api_keys: Vec::new(),
            ui: UiConfig::default(),
        }
    }
}

impl UltimateConfig {
    /// Parse an `UltimateConfig` from JSON with environment variable interpolation.
    pub fn from_json_str(raw: &str) -> UrResult<Self> {
        let mut value: serde_json::Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(_) => {
                let interpolated = interpolate_env_vars(raw);
                serde_json::from_str(&interpolated)
                    .map_err(|e| UrError::config(format!("failed to parse config JSON: {e}")))?
            }
        };
        interpolate_json_value(&mut value);
        serde_json::from_value(value)
            .map_err(|e| UrError::config(format!("invalid UltimateConfig schema: {e}")))
    }

    /// Load configuration from a file path, applying environment interpolation.
    pub fn load_from_path(path: &Path) -> UrResult<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            UrError::config(format!(
                "failed to read config file '{}': {e}",
                path.display()
            ))
        })?;
        Self::from_json_str(&raw)
    }

    /// Persist configuration as pretty-printed JSON, creating parent directories if needed.
    pub fn save_to_path(&self, path: &Path) -> UrResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                UrError::storage(format!(
                    "failed to create config directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| UrError::config(format!("failed to serialize config: {e}")))?;
        std::fs::write(path, json).map_err(|e| {
            UrError::storage(format!(
                "failed to write config file '{}': {e}",
                path.display()
            ))
        })
    }
}

fn default_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn default_priority() -> i32 {
    100
}

fn default_weight() -> u32 {
    1
}

// ── Server Configuration ───────────────────────────────────────────────────────

/// Gateway HTTP server settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    #[serde(default = "default_api_timeout_ms")]
    pub api_timeout_ms: u64,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default = "default_true")]
    pub enable_web_console: bool,
    #[serde(default = "default_true")]
    pub enable_mcp: bool,
    #[serde(default)]
    pub enable_a2a: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            api_key: None,
            proxy_url: None,
            api_timeout_ms: DEFAULT_API_TIMEOUT_MS,
            log_level: "info".to_string(),
            enable_web_console: true,
            enable_mcp: true,
            enable_a2a: false,
        }
    }
}

fn default_host() -> String {
    DEFAULT_HOST.to_string()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_api_timeout_ms() -> u64 {
    DEFAULT_API_TIMEOUT_MS
}

fn default_log_level() -> String {
    "info".to_string()
}

// ── Provider Accounts ──────────────────────────────────────────────────────────

/// Configured provider credential / account entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderAccountConfig {
    pub id: String,
    pub provider_id: String,
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_format_override: Option<WireFormat>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub extra_headers: IndexMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_transformers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_tpm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_usd: Option<f64>,
}

impl Default for ProviderAccountConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            provider_id: String::new(),
            label: String::new(),
            enabled: true,
            priority: 100,
            weight: 1,
            api_key: None,
            base_url_override: None,
            wire_format_override: None,
            extra_headers: IndexMap::new(),
            oauth_access_token: None,
            oauth_refresh_token: None,
            oauth_expires_at: None,
            cookie: None,
            models: Vec::new(),
            custom_transformers: Vec::new(),
            quota_rpm: None,
            quota_tpm: None,
            daily_budget_usd: None,
        }
    }
}

// ── Scenario Routing (CCR-compatible) ──────────────────────────────────────────

/// Built-in automatic scenario routing configuration (full Claude Code Router parity).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenarioRoutingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub think: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_context: Option<String>,
    #[serde(default = "default_long_context_threshold")]
    pub long_context_threshold: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default = "default_true")]
    pub subagent_tag_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_router_path: Option<String>,
}

impl Default for ScenarioRoutingConfig {
    fn default() -> Self {
        Self {
            default: None,
            background: None,
            think: None,
            long_context: None,
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: None,
            image: None,
            subagent_tag_enabled: true,
            custom_router_path: None,
        }
    }
}

fn default_long_context_threshold() -> u64 {
    DEFAULT_LONG_CONTEXT_THRESHOLD
}

// ── Declarative Routing Rules ──────────────────────────────────────────────────

/// How a `RoutingRule` matches incoming requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleMatchKind {
    #[default]
    Condition,
    ModelPrefix,
    Script,
}

/// Comparison operators for `RuleCondition` (all 10 CCR v3 operators).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleOperator {
    #[serde(alias = "equals", alias = "==")]
    Eq,
    #[serde(alias = "not_equals", alias = "!=")]
    Neq,
    Contains,
    #[serde(alias = "not_contains")]
    NotContains,
    #[serde(alias = "starts_with")]
    StartsWith,
    #[serde(alias = "ends_with")]
    EndsWith,
    Regex,
    #[serde(alias = ">")]
    Gt,
    #[serde(alias = "<")]
    Lt,
    In,
}

/// Single predicate evaluated against a request context field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleCondition {
    pub field: String,
    pub operator: RuleOperator,
    pub value: serde_json::Value,
    #[serde(default)]
    pub case_insensitive: bool,
}

/// Request mutation applied when a `RoutingRule` matches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum RewriteOp {
    SetModel {
        model: String,
    },
    SetTemperature {
        value: f64,
    },
    SetMaxTokens {
        value: u32,
    },
    SetHeader {
        name: String,
        value: String,
    },
    RemoveHeader {
        name: String,
    },
    PrependSystem {
        text: String,
    },
    AppendSystem {
        text: String,
    },
    SetThinking {
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_tokens: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    SetExtraParam {
        key: String,
        value: serde_json::Value,
    },
}

/// Custom routing rule evaluated in ascending `priority` order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingRule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub match_kind: RuleMatchKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<RuleCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewrite_ops: Vec<RewriteOp>,
}

// ── Combos & Load-Balancing Strategies (All 22 OmniRoute + 9router strategies) ─

/// Multi-target routing and load-balancing strategy for a Combo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComboStrategy {
    #[default]
    Priority,
    Fallback,
    RoundRobin,
    Weighted,
    P2c,
    Random,
    LeastUsed,
    CostOptimized,
    Latency,
    ResetAware,
    ResetWindow,
    ExpiryFirst,
    Headroom,
    QuotaWeighted,
    StrictRandom,
    Auto,
    Lkgp,
    ContextOptimized,
    CacheOptimized,
    ContextRelay,
    Fusion,
    Pipeline,
}

impl ComboStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Priority => "priority",
            Self::Fallback => "fallback",
            Self::RoundRobin => "round-robin",
            Self::Weighted => "weighted",
            Self::P2c => "p2c",
            Self::Random => "random",
            Self::LeastUsed => "least-used",
            Self::CostOptimized => "cost-optimized",
            Self::Latency => "latency",
            Self::ResetAware => "reset-aware",
            Self::ResetWindow => "reset-window",
            Self::ExpiryFirst => "expiry-first",
            Self::Headroom => "headroom",
            Self::QuotaWeighted => "quota-weighted",
            Self::StrictRandom => "strict-random",
            Self::Auto => "auto",
            Self::Lkgp => "lkgp",
            Self::ContextOptimized => "context-optimized",
            Self::CacheOptimized => "cache-optimized",
            Self::ContextRelay => "context-relay",
            Self::Fusion => "fusion",
            Self::Pipeline => "pipeline",
        }
    }

    /// All 22 supported combo strategies.
    pub fn all() -> &'static [ComboStrategy] {
        &[
            Self::Priority,
            Self::Fallback,
            Self::RoundRobin,
            Self::Weighted,
            Self::P2c,
            Self::Random,
            Self::LeastUsed,
            Self::CostOptimized,
            Self::Latency,
            Self::ResetAware,
            Self::ResetWindow,
            Self::ExpiryFirst,
            Self::Headroom,
            Self::QuotaWeighted,
            Self::StrictRandom,
            Self::Auto,
            Self::Lkgp,
            Self::ContextOptimized,
            Self::CacheOptimized,
            Self::ContextRelay,
            Self::Fusion,
            Self::Pipeline,
        ]
    }
}

impl fmt::Display for ComboStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ComboStrategy {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "priority" => Ok(Self::Priority),
            "fallback" => Ok(Self::Fallback),
            "round-robin" | "roundrobin" => Ok(Self::RoundRobin),
            "weighted" => Ok(Self::Weighted),
            "p2c" => Ok(Self::P2c),
            "random" => Ok(Self::Random),
            "least-used" | "leastused" => Ok(Self::LeastUsed),
            "cost-optimized" | "cost" => Ok(Self::CostOptimized),
            "latency" | "lowest-latency" => Ok(Self::Latency),
            "reset-aware" => Ok(Self::ResetAware),
            "reset-window" => Ok(Self::ResetWindow),
            "expiry-first" => Ok(Self::ExpiryFirst),
            "headroom" => Ok(Self::Headroom),
            "quota-weighted" => Ok(Self::QuotaWeighted),
            "strict-random" => Ok(Self::StrictRandom),
            "auto" => Ok(Self::Auto),
            "lkgp" => Ok(Self::Lkgp),
            "context-optimized" => Ok(Self::ContextOptimized),
            "cache-optimized" => Ok(Self::CacheOptimized),
            "context-relay" => Ok(Self::ContextRelay),
            "fusion" => Ok(Self::Fusion),
            "pipeline" => Ok(Self::Pipeline),
            _ => Err(UrError::validation(format!(
                "unknown combo strategy: '{s}'"
            ))),
        }
    }
}

/// Target member inside a `ComboConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboTarget {
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// Virtual model combo orchestrating multiple upstream targets with a strategy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboConfig {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub strategy: ComboStrategy,
    #[serde(default)]
    pub targets: Vec<ComboTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge_model: Option<String>,
    #[serde(default)]
    pub sticky_limit: u32,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_max_retries() -> u32 {
    3
}

// ── Resilience & Token Optimization ────────────────────────────────────────────

/// Context / prompt token reduction mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TokenSaverMode {
    #[default]
    Off,
    Lite,
    Rtk,
    Caveman,
    CcrTrim,
    Aggressive,
}

impl TokenSaverMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Lite => "lite",
            Self::Rtk => "rtk",
            Self::Caveman => "caveman",
            Self::CcrTrim => "ccr-trim",
            Self::Aggressive => "aggressive",
        }
    }
}

impl fmt::Display for TokenSaverMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Circuit breaker, cooldown, retry, security, and token-saving configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResilienceConfig {
    #[serde(default = "default_cb_threshold")]
    pub circuit_breaker_failure_threshold: u32,
    #[serde(default = "default_cb_reset_secs")]
    pub circuit_breaker_reset_secs: u64,
    #[serde(default = "default_cooldown_base_secs")]
    pub cooldown_base_secs: u64,
    #[serde(default = "default_cooldown_max_secs")]
    pub cooldown_max_secs: u64,
    #[serde(default = "default_true")]
    pub empty_stream_retry: bool,
    #[serde(default)]
    pub token_saver_mode: TokenSaverMode,
    #[serde(default)]
    pub pii_redaction_enabled: bool,
    #[serde(default)]
    pub prompt_injection_guard: bool,
    #[serde(default = "default_true")]
    pub cache_control_anchoring: bool,
}

impl Default for ResilienceConfig {
    fn default() -> Self {
        Self {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Off,
            pii_redaction_enabled: false,
            prompt_injection_guard: false,
            cache_control_anchoring: true,
        }
    }
}

fn default_cb_threshold() -> u32 {
    5
}

fn default_cb_reset_secs() -> u64 {
    60
}

fn default_cooldown_base_secs() -> u64 {
    5
}

fn default_cooldown_max_secs() -> u64 {
    300
}

// ── Profiles, Virtual Models, API Key Policies, UI ─────────────────────────────

/// Per-agent or per-workspace routing profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_overrides: Option<ScenarioRoutingConfig>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub env_overrides: IndexMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_ids: Vec<String>,
}

/// Configuration for synthetic / virtual model capabilities (vision bridge, search, fusion, archive).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VirtualModelsConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_bridge_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_api_key: Option<String>,
    #[serde(default)]
    pub fusion_enabled: bool,
    #[serde(default)]
    pub context_archive_enabled: bool,
}

/// Issued gateway client API key policy (stores SHA-256 hash, never plaintext secret).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyPolicy {
    pub id: String,
    pub name: String,
    pub key_prefix: String,
    pub key_hash: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpm_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_usd: Option<f64>,
    pub created_at: DateTime<Utc>,
}

impl ApiKeyPolicy {
    /// Construct a new enabled `ApiKeyPolicy` with a generated UUID and SHA-256 key hash.
    pub fn new_from_secret(name: impl Into<String>, plaintext_key: &str) -> Self {
        let key_prefix: String = plaintext_key.chars().take(8).collect();
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            key_prefix,
            key_hash: Self::hash_key(plaintext_key),
            enabled: true,
            allowed_models: Vec::new(),
            allowed_providers: Vec::new(),
            rpm_limit: None,
            daily_budget_usd: None,
            created_at: Utc::now(),
        }
    }

    /// Compute the canonical SHA-256 hex digest of a plaintext API key.
    pub fn hash_key(plaintext: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(plaintext.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Constant-length comparison against this policy's stored SHA-256 hash.
    pub fn verify_key(&self, plaintext: &str) -> bool {
        if !self.enabled {
            return false;
        }
        let candidate = Self::hash_key(plaintext);
        constant_time_eq(self.key_hash.as_bytes(), candidate.as_bytes())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// Desktop and Web Console UI preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UiConfig {
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub sidebar_collapsed: bool,
}

// ── Environment Variable Interpolation ─────────────────────────────────────────

fn env_var_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}|\$([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid env interpolation regex")
    })
}

/// Interpolate `${VAR}`, `$VAR`, and `${VAR:-default}` references using the process environment.
///
/// Unset variables without a default are left intact (matching Claude Code Router behavior).
/// For `${VAR:-default}`, if `VAR` is unset or empty, `default` is substituted.
pub fn interpolate_env_vars(raw: &str) -> String {
    interpolate_env_vars_with(raw, |name| std::env::var(name).ok())
}

/// Pure, testable variant of `interpolate_env_vars` accepting a custom lookup closure.
pub fn interpolate_env_vars_with<F>(raw: &str, lookup: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    env_var_regex()
        .replace_all(raw, |caps: &Captures<'_>| {
            if let Some(var_name) = caps.get(1) {
                let val = lookup(var_name.as_str());
                if let Some(default_val) = caps.get(2) {
                    match val {
                        Some(v) if !v.is_empty() => v,
                        _ => default_val.as_str().to_string(),
                    }
                } else {
                    val.unwrap_or_else(|| caps[0].to_string())
                }
            } else if let Some(var_name) = caps.get(3) {
                lookup(var_name.as_str()).unwrap_or_else(|| caps[0].to_string())
            } else {
                caps[0].to_string()
            }
        })
        .into_owned()
}

/// Recursively interpolate environment variables across all string values in a `serde_json::Value`.
pub fn interpolate_json_value(value: &mut serde_json::Value) {
    interpolate_json_value_with(value, &|name| std::env::var(name).ok());
}

/// Pure, testable variant of `interpolate_json_value` accepting a custom lookup closure.
pub fn interpolate_json_value_with<F>(value: &mut serde_json::Value, lookup: &F)
where
    F: Fn(&str) -> Option<String>,
{
    match value {
        serde_json::Value::String(s) => {
            *s = interpolate_env_vars_with(s, lookup);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                interpolate_json_value_with(item, lookup);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                interpolate_json_value_with(v, lookup);
            }
        }
        _ => {}
    }
}

// ── Claude Code Router (CCR v1/v2/v3) Migration ────────────────────────────────

/// Import a legacy Claude Code Router (`~/.claude-code-router/config.json`) configuration
/// (v1, v2, or v3 format) into a native `UltimateConfig`.
pub fn import_ccr_config(json_str: &str) -> UrResult<UltimateConfig> {
    import_ccr_config_with_env(json_str, |name| std::env::var(name).ok())
}

/// Testable CCR importer accepting a custom environment variable lookup closure.
pub fn import_ccr_config_with_env<F>(json_str: &str, lookup: F) -> UrResult<UltimateConfig>
where
    F: Fn(&str) -> Option<String>,
{
    let mut root: serde_json::Value = match serde_json::from_str(json_str) {
        Ok(v) => v,
        Err(_) => {
            let expanded = interpolate_env_vars_with(json_str, &lookup);
            serde_json::from_str(&expanded)
                .map_err(|e| UrError::config(format!("invalid CCR config JSON: {e}")))?
        }
    };
    interpolate_json_value_with(&mut root, &lookup);

    let obj = root
        .as_object()
        .ok_or_else(|| UrError::config("CCR config root must be a JSON object"))?;

    let mut cfg = UltimateConfig::default();

    // 1. Server fields (CCR uses SCREAMING_SNAKE_CASE, also tolerate camelCase/snake_case)
    if let Some(api_key) = get_non_empty_str(obj, &["APIKEY", "apiKey", "api_key"]) {
        cfg.server.api_key = Some(api_key);
    }
    if let Some(host) = get_non_empty_str(obj, &["HOST", "host"]) {
        cfg.server.host = host;
    }
    if let Some(port) = get_u64_flexible(obj, &["PORT", "port"])
        && let Ok(p) = u16::try_from(port)
        && p > 0
    {
        cfg.server.port = p;
    }
    if let Some(proxy) = get_non_empty_str(obj, &["PROXY_URL", "proxyUrl", "proxy_url"]) {
        cfg.server.proxy_url = Some(proxy);
    }
    if let Some(timeout) =
        get_u64_flexible(obj, &["API_TIMEOUT_MS", "apiTimeoutMs", "api_timeout_ms"])
    {
        cfg.server.api_timeout_ms = timeout;
    }
    if let Some(log_level) = get_non_empty_str(obj, &["LOG_LEVEL", "logLevel", "log_level"]) {
        cfg.server.log_level = log_level;
    }
    if let Some(custom_router) = get_non_empty_str(
        obj,
        &[
            "CUSTOM_ROUTER_PATH",
            "customRouterPath",
            "custom_router_path",
        ],
    ) {
        cfg.scenarios.custom_router_path = Some(custom_router);
    }

    // 2. Global `transformers` plugins list (CCR v2/v3 custom transformer modules)
    let mut global_transformers: Vec<String> = Vec::new();
    if let Some(transformers) = obj
        .get("transformers")
        .or_else(|| obj.get("Transformers"))
        .and_then(|v| v.as_array())
    {
        for item in transformers {
            if let Some(s) = item.as_str() {
                if !s.trim().is_empty() {
                    global_transformers.push(s.trim().to_string());
                }
            } else if let Some(t_obj) = item.as_object()
                && let Some(path) = t_obj.get("path").and_then(|v| v.as_str())
                && !path.trim().is_empty()
            {
                global_transformers.push(path.trim().to_string());
            }
        }
    }

    // 3. `Providers` array
    if let Some(providers) = obj
        .get("Providers")
        .or_else(|| obj.get("providers"))
        .and_then(|v| v.as_array())
    {
        for (idx, p_val) in providers.iter().enumerate() {
            let Some(p_obj) = p_val.as_object() else {
                continue;
            };
            let Some(name) = get_non_empty_str(p_obj, &["name", "id"]) else {
                continue;
            };

            let base_url = get_non_empty_str(
                p_obj,
                &["api_base_url", "apiBaseUrl", "base_url", "baseUrl"],
            );
            let api_key = get_non_empty_str(p_obj, &["api_key", "apiKey"]);
            let models: Vec<String> = p_obj
                .get("models")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();

            let mut custom_transformers = extract_ccr_transformers(p_obj.get("transformer"));
            for gt in &global_transformers {
                if !custom_transformers.contains(gt) {
                    custom_transformers.push(gt.clone());
                }
            }

            let mut extra_headers = IndexMap::new();
            if let Some(headers_obj) = p_obj.get("headers").and_then(|v| v.as_object()) {
                for (k, v) in headers_obj {
                    if let Some(s) = v.as_str() {
                        extra_headers.insert(k.clone(), s.to_string());
                    }
                }
            }

            let provider_id = infer_ccr_provider_id(&name, base_url.as_deref());
            let wire_format_override =
                infer_ccr_wire_format(&name, base_url.as_deref(), &custom_transformers);

            cfg.providers.push(ProviderAccountConfig {
                id: name.clone(),
                provider_id,
                label: name,
                enabled: p_obj
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                priority: ((idx as i32) + 1) * 10,
                weight: 1,
                api_key,
                base_url_override: base_url,
                wire_format_override,
                extra_headers,
                models,
                custom_transformers,
                ..Default::default()
            });
        }
    }

    // 4. `Router` scenario mappings
    if let Some(router) = obj
        .get("Router")
        .or_else(|| obj.get("router"))
        .and_then(|v| v.as_object())
    {
        cfg.scenarios.default = get_non_empty_str(router, &["default"]);
        cfg.scenarios.background = get_non_empty_str(router, &["background"]);
        cfg.scenarios.think = get_non_empty_str(router, &["think"]);
        cfg.scenarios.long_context = get_non_empty_str(router, &["longContext", "long_context"]);
        if let Some(threshold) =
            get_u64_flexible(router, &["longContextThreshold", "long_context_threshold"])
        {
            cfg.scenarios.long_context_threshold = threshold;
        }
        cfg.scenarios.web_search = get_non_empty_str(router, &["webSearch", "web_search"]);
        cfg.scenarios.image = get_non_empty_str(router, &["image"]);
    }

    Ok(cfg)
}

fn get_non_empty_str(
    obj: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    for &key in keys {
        if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn get_u64_flexible(
    obj: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<u64> {
    for &key in keys {
        if let Some(val) = obj.get(key) {
            if let Some(n) = val.as_u64() {
                return Some(n);
            }
            if let Some(s) = val.as_str()
                && let Ok(n) = s.trim().parse::<u64>()
            {
                return Some(n);
            }
        }
    }
    None
}

/// Extract transformer names from a CCR provider's `transformer` object:
/// `{ "use": ["openrouter", ["maxtoken", { "max_tokens": 65536 }]], "model-a": { "use": ["deepseek"] } }`.
fn extract_ccr_transformers(val: Option<&serde_json::Value>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(t_obj) = val.and_then(|v| v.as_object()) else {
        return out;
    };

    let push_use_array =
        |arr: &[serde_json::Value], prefix: Option<&str>, dest: &mut Vec<String>| {
            for entry in arr {
                let name = if let Some(s) = entry.as_str() {
                    Some(s.trim().to_string())
                } else if let Some(tuple) = entry.as_array() {
                    tuple
                        .first()
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                } else {
                    None
                };
                if let Some(n) = name
                    && !n.is_empty()
                {
                    let formatted = match prefix {
                        Some(p) => format!("{p}:{n}"),
                        None => n,
                    };
                    if !dest.contains(&formatted) {
                        dest.push(formatted);
                    }
                }
            }
        };

    if let Some(use_arr) = t_obj.get("use").and_then(|v| v.as_array()) {
        push_use_array(use_arr, None, &mut out);
    }

    for (key, sub) in t_obj {
        if key == "use" {
            continue;
        }
        if let Some(sub_use) = sub.get("use").and_then(|v| v.as_array()) {
            push_use_array(sub_use, Some(key), &mut out);
        }
    }

    out
}

fn infer_ccr_provider_id(name: &str, base_url: Option<&str>) -> String {
    let lower_name = name.trim().to_ascii_lowercase();
    let url = base_url.unwrap_or("").to_ascii_lowercase();

    if url.contains("openrouter.ai") || lower_name.contains("openrouter") {
        "openrouter".to_string()
    } else if url.contains("api.anthropic.com") || lower_name == "anthropic" {
        "anthropic".to_string()
    } else if url.contains("api.openai.com") || lower_name == "openai" {
        "openai".to_string()
    } else if url.contains("generativelanguage.googleapis.com") || lower_name.contains("gemini") {
        "gemini".to_string()
    } else if url.contains("api.deepseek.com") || lower_name.contains("deepseek") {
        "deepseek".to_string()
    } else if url.contains("api.groq.com") || lower_name.contains("groq") {
        "groq".to_string()
    } else if url.contains("api.x.ai") || lower_name == "xai" || lower_name == "grok" {
        "xai".to_string()
    } else if url.contains("api.mistral.ai") || lower_name.contains("mistral") {
        "mistral".to_string()
    } else if url.contains("dashscope") || lower_name.contains("qwen") {
        "dashscope".to_string()
    } else if url.contains("moonshot") || lower_name.contains("kimi") {
        "moonshot".to_string()
    } else if url.contains("bigmodel.cn")
        || lower_name.contains("zhipu")
        || lower_name.contains("glm")
    {
        "zhipu".to_string()
    } else if url.contains("minimax") || lower_name.contains("minimax") {
        "minimax".to_string()
    } else if url.contains("11434") || lower_name.contains("ollama") {
        "ollama".to_string()
    } else if url.contains("api.together") || lower_name.contains("together") {
        "together".to_string()
    } else if url.contains("fireworks.ai") || lower_name.contains("fireworks") {
        "fireworks".to_string()
    } else if url.contains("cerebras.ai") || lower_name.contains("cerebras") {
        "cerebras".to_string()
    } else if url.contains("siliconflow") || lower_name.contains("siliconflow") {
        "siliconflow".to_string()
    } else if url.contains("volces.com") || lower_name.contains("volcengine") {
        "volcengine".to_string()
    } else {
        lower_name
    }
}

fn infer_ccr_wire_format(
    name: &str,
    base_url: Option<&str>,
    transformers: &[String],
) -> Option<WireFormat> {
    let url = base_url.unwrap_or("").to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    let has_provider_transformer = |needle: &str| {
        transformers.iter().any(|t| {
            // Skip model-scoped entries (`model:transformer`) and file paths
            !t.contains(':') && !t.contains('/') && t.eq_ignore_ascii_case(needle)
        })
    };

    if url.contains("/v1/messages") || url.contains("api.anthropic.com") {
        Some(WireFormat::AnthropicMessages)
    } else if url.contains("generativelanguage.googleapis.com") {
        Some(WireFormat::Gemini)
    } else if url.contains("aiplatform.googleapis.com") {
        Some(WireFormat::Vertex)
    } else if url.contains("/api/chat") {
        Some(WireFormat::Ollama)
    } else if url.contains("/responses") {
        Some(WireFormat::OpenAiResponses)
    } else if url.contains("/chat/completions") {
        Some(WireFormat::OpenAiChat)
    } else if has_provider_transformer("anthropic") || lower_name == "anthropic" {
        Some(WireFormat::AnthropicMessages)
    } else if has_provider_transformer("gemini") || lower_name == "gemini" {
        Some(WireFormat::Gemini)
    } else if has_provider_transformer("vertex") || lower_name == "vertex" {
        Some(WireFormat::Vertex)
    } else if lower_name == "ollama" {
        Some(WireFormat::Ollama)
    } else if !url.is_empty() {
        Some(WireFormat::OpenAiChat)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn interpolates_all_env_var_forms() {
        let mut vars = HashMap::new();
        vars.insert("OPENAI_API_KEY", "sk-live-123");
        vars.insert("HOST_VAR", "0.0.0.0");
        vars.insert("EMPTY_VAR", "");

        let lookup = |k: &str| vars.get(k).map(|s| (*s).to_string());

        assert_eq!(
            interpolate_env_vars_with("Bearer ${OPENAI_API_KEY}", lookup),
            "Bearer sk-live-123"
        );
        assert_eq!(
            interpolate_env_vars_with("key=$OPENAI_API_KEY/v1", lookup),
            "key=sk-live-123/v1"
        );
        assert_eq!(
            interpolate_env_vars_with("${HOST_VAR:-127.0.0.1}:${PORT_VAR:-3456}", lookup),
            "0.0.0.0:3456"
        );
        // Empty var triggers `:-` default fallback
        assert_eq!(
            interpolate_env_vars_with("${EMPTY_VAR:-http://127.0.0.1:11434/v1}", lookup),
            "http://127.0.0.1:11434/v1"
        );
        // Unset var without default stays untouched; currency `$500` stays untouched
        assert_eq!(
            interpolate_env_vars_with("cost=$500 missing=${MISSING} plain=$MISSING", lookup),
            "cost=$500 missing=${MISSING} plain=$MISSING"
        );
    }

    #[test]
    fn imports_ccr_v1_v2_v3_config() {
        let mut vars = HashMap::new();
        vars.insert("OR_KEY", "sk-or-test-999");
        vars.insert("DS_KEY", "sk-ds-test-777");
        let lookup = |k: &str| vars.get(k).map(|s| (*s).to_string());

        let ccr_json = r#"{
            "APIKEY": "${GATEWAY_SECRET:-my-local-secret}",
            "HOST": "0.0.0.0",
            "PORT": 4567,
            "PROXY_URL": "http://127.0.0.1:7890",
            "API_TIMEOUT_MS": "900000",
            "CUSTOM_ROUTER_PATH": "/home/user/.claude-code-router/custom-router.js",
            "transformers": [
                { "path": "/home/user/.claude-code-router/plugins/audit.js" }
            ],
            "Providers": [
                {
                    "name": "openrouter",
                    "api_base_url": "https://openrouter.ai/api/v1/chat/completions",
                    "api_key": "$OR_KEY",
                    "models": ["anthropic/claude-sonnet-4-6", "google/gemini-2.5-pro"],
                    "transformer": {
                        "use": ["openrouter", ["maxtoken", { "max_tokens": 65536 }]],
                        "google/gemini-2.5-pro": { "use": ["reasoning"] }
                    }
                },
                {
                    "name": "deepseek",
                    "api_base_url": "https://api.deepseek.com/chat/completions",
                    "api_key": "${DS_KEY}",
                    "models": ["deepseek-chat", "deepseek-reasoner"],
                    "transformer": {
                        "use": ["deepseek"]
                    }
                }
            ],
            "Router": {
                "default": "openrouter,anthropic/claude-sonnet-4-6",
                "background": "deepseek,deepseek-chat",
                "think": "deepseek,deepseek-reasoner",
                "longContext": "openrouter,google/gemini-2.5-pro",
                "longContextThreshold": 85000,
                "webSearch": "openrouter,google/gemini-2.5-pro",
                "image": "openrouter,anthropic/claude-sonnet-4-6"
            }
        }"#;

        let cfg = import_ccr_config_with_env(ccr_json, lookup).expect("import CCR");
        assert_eq!(cfg.server.api_key.as_deref(), Some("my-local-secret"));
        assert_eq!(cfg.server.host, "0.0.0.0");
        assert_eq!(cfg.server.port, 4567);
        assert_eq!(
            cfg.server.proxy_url.as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(cfg.server.api_timeout_ms, 900_000);
        assert_eq!(
            cfg.scenarios.custom_router_path.as_deref(),
            Some("/home/user/.claude-code-router/custom-router.js")
        );
        assert_eq!(cfg.providers.len(), 2);

        let or_acc = &cfg.providers[0];
        assert_eq!(or_acc.id, "openrouter");
        assert_eq!(or_acc.provider_id, "openrouter");
        assert_eq!(or_acc.api_key.as_deref(), Some("sk-or-test-999"));
        assert_eq!(or_acc.wire_format_override, Some(WireFormat::OpenAiChat));
        assert!(
            or_acc
                .custom_transformers
                .contains(&"openrouter".to_string())
        );
        assert!(or_acc.custom_transformers.contains(&"maxtoken".to_string()));
        assert!(
            or_acc
                .custom_transformers
                .contains(&"google/gemini-2.5-pro:reasoning".to_string())
        );
        assert!(
            or_acc
                .custom_transformers
                .contains(&"/home/user/.claude-code-router/plugins/audit.js".to_string())
        );

        let ds_acc = &cfg.providers[1];
        assert_eq!(ds_acc.api_key.as_deref(), Some("sk-ds-test-777"));

        assert_eq!(
            cfg.scenarios.default.as_deref(),
            Some("openrouter,anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            cfg.scenarios.background.as_deref(),
            Some("deepseek,deepseek-chat")
        );
        assert_eq!(
            cfg.scenarios.think.as_deref(),
            Some("deepseek,deepseek-reasoner")
        );
        assert_eq!(
            cfg.scenarios.long_context.as_deref(),
            Some("openrouter,google/gemini-2.5-pro")
        );
        assert_eq!(cfg.scenarios.long_context_threshold, 85_000);
        assert_eq!(
            cfg.scenarios.web_search.as_deref(),
            Some("openrouter,google/gemini-2.5-pro")
        );
        assert_eq!(
            cfg.scenarios.image.as_deref(),
            Some("openrouter,anthropic/claude-sonnet-4-6")
        );
    }

    #[test]
    fn all_22_combo_strategies_roundtrip() {
        assert_eq!(ComboStrategy::all().len(), 22);
        for &strategy in ComboStrategy::all() {
            let s = strategy.to_string();
            let parsed: ComboStrategy = s.parse().expect("parse strategy");
            assert_eq!(parsed, strategy);
            let json = serde_json::to_string(&strategy).unwrap();
            let back: ComboStrategy = serde_json::from_str(&json).unwrap();
            assert_eq!(back, strategy);
        }
    }

    #[test]
    fn ultimate_config_and_api_key_policy_roundtrip() {
        let secret = "ur_live_super_secret_token_42";
        let policy = ApiKeyPolicy {
            id: "key_1".into(),
            name: "CI Runner".into(),
            key_prefix: "ur_live_".into(),
            key_hash: ApiKeyPolicy::hash_key(secret),
            enabled: true,
            allowed_models: vec!["claude-*".into()],
            allowed_providers: vec!["anthropic".into()],
            rpm_limit: Some(60),
            daily_budget_usd: Some(25.0),
            created_at: Utc::now(),
        };
        assert!(policy.verify_key(secret));
        assert!(!policy.verify_key("wrong_secret"));

        let mut cfg = UltimateConfig::default();
        cfg.api_keys.push(policy);
        cfg.rules.push(RoutingRule {
            id: "r1".into(),
            name: "Big prompts to Gemini".into(),
            enabled: true,
            priority: 10,
            match_kind: RuleMatchKind::Condition,
            conditions: vec![RuleCondition {
                field: "token_count".into(),
                operator: RuleOperator::Gt,
                value: serde_json::json!(60000),
                case_insensitive: false,
            }],
            model_prefix: None,
            script: None,
            target: "google,gemini-2.5-pro".into(),
            fallback_targets: vec!["anthropic,claude-sonnet-4-6".into()],
            rewrite_ops: vec![RewriteOp::SetMaxTokens { value: 8192 }],
        });
        cfg.combos.push(ComboConfig {
            id: "c1".into(),
            name: "Coding Combo".into(),
            strategy: ComboStrategy::CacheOptimized,
            targets: vec![ComboTarget {
                target: "anthropic,claude-opus-4-6".into(),
                account_id: Some("anth-main".into()),
                model: Some("claude-opus-4-6".into()),
                weight: 2,
                priority: 10,
                enabled: true,
                role: None,
            }],
            judge_model: None,
            sticky_limit: 5,
            max_retries: 3,
            enabled: true,
        });

        let json = serde_json::to_string_pretty(&cfg).unwrap();
        let back: UltimateConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn default_paths_are_well_formed() {
        assert!(config_path().ends_with("config.json"));
        assert!(db_path().ends_with("ultimate-router.db"));
        assert!(!service_file_path().as_os_str().is_empty());
    }

    #[test]
    fn rule_operators_api_key_factory_and_ccr_errors() {
        let ops = [
            RuleOperator::Eq,
            RuleOperator::Neq,
            RuleOperator::Contains,
            RuleOperator::NotContains,
            RuleOperator::StartsWith,
            RuleOperator::EndsWith,
            RuleOperator::Regex,
            RuleOperator::Gt,
            RuleOperator::Lt,
            RuleOperator::In,
        ];
        for op in ops {
            let s = serde_json::to_string(&op).unwrap();
            let back: RuleOperator = serde_json::from_str(&s).unwrap();
            assert_eq!(back, op);
        }

        let policy = ApiKeyPolicy::new_from_secret("Dev Key", "ur_dev_1234567890");
        assert_eq!(policy.key_prefix, "ur_dev_1");
        assert!(policy.verify_key("ur_dev_1234567890"));
        assert!(!policy.id.is_empty());

        assert!(import_ccr_config("not json").is_err());
        assert!(import_ccr_config("[1, 2, 3]").is_err());

        let parsed = UltimateConfig::from_json_str(
            r#"{ "server": { "host": "${UR_TEST_UNSET_HOST:-127.0.0.1}", "port": 3456 } }"#,
        )
        .unwrap();
        assert_eq!(parsed.server.host, "127.0.0.1");
        assert_eq!(parsed.server.port, 3456);
    }
}
