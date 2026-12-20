//! Foundation crate for **Ultimate Router** (`ur-core`).
//!
//! Provides strictly-typed error handling, wire formats, Canonical Internal Representation (IR),
//! unified thinking suffix parsing, fast token estimation, full configuration & CCR migration,
//! built-in model pricing, and shared telemetry/UI snapshot types.

pub mod config;
pub mod error;
pub mod pricing;
pub mod protocol;
pub mod thinking;
pub mod tokens;
pub mod types;

// Flat convenience re-exports for downstream crates
pub use config::{
    ApiKeyPolicy, CONFIG_SCHEMA_VERSION, ComboConfig, ComboStrategy, ComboTarget,
    DEFAULT_API_TIMEOUT_MS, DEFAULT_HOST, DEFAULT_LONG_CONTEXT_THRESHOLD, DEFAULT_PORT,
    ProfileConfig, ProviderAccountConfig, ResilienceConfig, RewriteOp, RoutingRule, RuleCondition,
    RuleMatchKind, RuleOperator, ScenarioRoutingConfig, ServerConfig, ThemeMode, TokenSaverMode,
    UiConfig, UltimateConfig, VirtualModelsConfig, config_path, data_dir, db_path,
    import_ccr_config, import_ccr_config_with_env, interpolate_env_vars, interpolate_env_vars_with,
    interpolate_json_value, interpolate_json_value_with, service_file_path,
};
pub use error::{UrError, UrResult};
pub use pricing::{ModelPricing, estimate_cost_usd, lookup_model_pricing};
pub use protocol::{
    AuthKind, CacheControl, CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalRole,
    CanonicalStreamEvent, CanonicalTool, Capability, ContentPart, FinishReason, ProviderCategory,
    ResponseFormat, ThinkingConfig, TokenUsage, ToolChoice, WireFormat,
};
pub use thinking::{
    KNOWN_PROVIDER_PREFIXES, ParsedModelSpec, ThinkingDirective, ThinkingLevel,
    is_known_provider_prefix, parse_model_spec, parse_model_spec_with_providers,
};
pub use tokens::{
    DEFAULT_IMAGE_TOKENS, LOW_DETAIL_IMAGE_TOKENS, estimate_canonical_request_tokens,
    estimate_image_tokens_for_dimensions, estimate_image_tokens_from_base64,
    estimate_request_tokens, estimate_text_tokens, parse_image_dimensions,
};
pub use types::{
    CircuitState, GatewayStatus, LiveEvent, ModelUsageBreakdown, PresetDefinition,
    ProviderHealthSnapshot, ProviderUsageBreakdown, RequestLogEntry, RouteAttempt, RouteTrace,
    UsageSummary, new_request_id,
};
