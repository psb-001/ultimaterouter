//! Complete routing, 22-strategy combo orchestration, 3-layer resilience engine,
//! multi-account quota rotation, declarative/scripted rule evaluation, and legacy
//! `CUSTOM_ROUTER_PATH` JS router bridge for **Ultimate Router** (`ur-routing`).

pub mod accounts;
pub mod combos;
pub mod engine;
pub mod resilience;
pub mod rules;

#[cfg(test)]
mod tests;

// Flat convenience re-exports for downstream crates (`ur-gateway`, `ur-cli`, `ur-desktop`)
pub use accounts::{AccountQuotaSnapshot, AccountSelectionPolicy, AccountSelector};
pub use combos::{
    ComboContext, ComboResolution, ComboResolver, ExecutionMode, ResolvedCandidate,
    estimate_model_context_window, fnv1a_64,
};
pub use engine::{RouteDecision, RouteInput, RoutingEngine, extract_subagent_model_tag};
pub use resilience::{
    AccountUsageWindow, ModelLockoutInfo, ProviderCircuitInfo, ProviderCircuitState,
    ResilienceTracker, parse_retry_after_header,
};
pub use rules::{
    DEFAULT_CUSTOM_ROUTER_TIMEOUT_MS, FieldValue, RouteContext, RuleContext, RuleMatch,
    apply_rewrite_ops, evaluate_condition, evaluate_custom_router_js,
    evaluate_custom_router_js_with_timeout, evaluate_rules, evaluate_script_expression,
    evaluate_single_rule,
};
