//! Shared runtime telemetry, routing trace, live event, health snapshot, and preset types
//! consumed across the gateway, storage layer, CLI, Web Console, and native Desktop UI.

use std::fmt;

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{
    ComboConfig, ComboStrategy, ResilienceConfig, RoutingRule, ScenarioRoutingConfig,
};
use crate::protocol::{TokenUsage, WireFormat};
use crate::thinking::ThinkingLevel;

/// Generate a unique request correlation ID (`req_<32 hex chars>`).
pub fn new_request_id() -> String {
    format!("req_{}", Uuid::new_v4().simple())
}

/// Circuit breaker state for a provider account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CircuitState {
    #[default]
    Closed,
    Open,
    HalfOpen,
}

impl CircuitState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
            Self::HalfOpen => "half-open",
        }
    }
}

impl fmt::Display for CircuitState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Record of an individual upstream attempt during routing/failover execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteAttempt {
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub succeeded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Full explainable routing decision trace for a single request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTrace {
    pub request_id: String,
    pub requested_model: String,
    pub resolved_provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_account_id: Option<String>,
    pub resolved_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_combo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combo_strategy: Option<ComboStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(default)]
    pub estimated_input_tokens: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<RouteAttempt>,
    #[serde(default)]
    pub token_saver_applied: bool,
    #[serde(default)]
    pub tokens_saved: u64,
    pub timestamp: DateTime<Utc>,
}

/// Persisted request log entry for analytics, audit, and live request inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestLogEntry {
    pub id: String,
    pub timestamp: DateTime<Utc>,
    pub method: String,
    pub path: String,
    pub ingress_format: WireFormat,
    pub egress_format: WireFormat,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub requested_model: String,
    pub resolved_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_id: Option<String>,
    pub status_code: u16,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub usage: TokenUsage,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<RouteTrace>,
}

/// Aggregated token/cost/latency breakdown for a single provider.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProviderUsageBreakdown {
    pub provider_id: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
}

/// Aggregated token/cost breakdown for a single model.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelUsageBreakdown {
    pub model: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
}

/// Aggregated usage and spend summary over a time window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSummary {
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    pub total_requests: u64,
    pub successful_requests: u64,
    pub failed_requests: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_reasoning_tokens: u64,
    pub total_tokens: u64,
    pub total_cost_usd: f64,
    pub avg_latency_ms: f64,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub by_provider: IndexMap<String, ProviderUsageBreakdown>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub by_model: IndexMap<String, ModelUsageBreakdown>,
}

/// Live health and quota telemetry snapshot for a configured provider account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderHealthSnapshot {
    pub account_id: String,
    pub provider_id: String,
    pub label: String,
    pub enabled: bool,
    pub circuit_state: CircuitState,
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<f64>,
    #[serde(default)]
    pub requests_last_minute: u64,
    #[serde(default)]
    pub tokens_last_minute: u64,
    #[serde(default)]
    pub daily_spend_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_remaining_pct: Option<f64>,
}

/// High-level runtime status snapshot of the Ultimate Router gateway daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayStatus {
    pub running: bool,
    pub version: String,
    pub host: String,
    pub port: u16,
    pub uptime_secs: u64,
    pub started_at: DateTime<Utc>,
    pub active_requests: u64,
    pub total_requests: u64,
    pub active_providers: usize,
    pub healthy_providers: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile_id: Option<String>,
    pub mcp_enabled: bool,
    pub a2a_enabled: bool,
}

/// Real-time telemetry event streamed to Web Console SSE/WebSocket clients and the native Desktop UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum LiveEvent {
    RequestStarted {
        request_id: String,
        model: String,
        ingress_format: WireFormat,
        timestamp: DateTime<Utc>,
    },
    RequestCompleted {
        entry: Box<RequestLogEntry>,
    },
    RouteDecision {
        trace: Box<RouteTrace>,
    },
    ProviderHealthChanged {
        snapshot: Box<ProviderHealthSnapshot>,
    },
    CircuitStateChanged {
        account_id: String,
        provider_id: String,
        from: CircuitState,
        to: CircuitState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        timestamp: DateTime<Utc>,
    },
    ConfigReloaded {
        timestamp: DateTime<Utc>,
    },
    QuotaWarning {
        account_id: String,
        provider_id: String,
        message: String,
        usage_pct: f64,
        timestamp: DateTime<Utc>,
    },
    GatewayStatusUpdate {
        status: Box<GatewayStatus>,
    },
}

/// Shareable routing preset bundle (scenarios, combos, rules, resilience tuning).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub scenarios: ScenarioRoutingConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub combos: Vec<ComboConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RoutingRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resilience: Option<ResilienceConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_types_serde_roundtrip() {
        let now = Utc::now();
        let trace = RouteTrace {
            request_id: "req_123".into(),
            requested_model: "claude-opus-4-6(high)".into(),
            resolved_provider: "anthropic".into(),
            resolved_account_id: Some("anth_primary".into()),
            resolved_model: "claude-opus-4-6".into(),
            matched_scenario: Some("think".into()),
            matched_rule_id: None,
            matched_rule_name: None,
            matched_combo_id: Some("coding-combo".into()),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: Some(ThinkingLevel::High),
            estimated_input_tokens: 4200,
            attempts: vec![RouteAttempt {
                provider_id: "anthropic".into(),
                account_id: Some("anth_primary".into()),
                model: "claude-opus-4-6".into(),
                status_code: Some(200),
                latency_ms: 850,
                succeeded: true,
                error: None,
            }],
            token_saver_applied: false,
            tokens_saved: 0,
            timestamp: now,
        };

        let entry = RequestLogEntry {
            id: "req_123".into(),
            timestamp: now,
            method: "POST".into(),
            path: "/v1/messages".into(),
            ingress_format: WireFormat::AnthropicMessages,
            egress_format: WireFormat::AnthropicMessages,
            provider_id: "anthropic".into(),
            account_id: Some("anth_primary".into()),
            requested_model: "claude-opus-4-6(high)".into(),
            resolved_model: "claude-opus-4-6".into(),
            api_key_id: None,
            status_code: 200,
            latency_ms: 850,
            ttft_ms: Some(180),
            stream: true,
            usage: TokenUsage {
                input_tokens: 4200,
                output_tokens: 900,
                cache_read_tokens: 1500,
                cache_write_tokens: 0,
                reasoning_tokens: 400,
                total_tokens: 7000,
            },
            cost_usd: 0.054,
            scenario: Some("think".into()),
            rule_id: None,
            combo_id: Some("coding-combo".into()),
            error: None,
            trace: Some(trace.clone()),
        };

        let event = LiveEvent::RequestCompleted {
            entry: Box::new(entry),
        };
        let json = serde_json::to_string(&event).unwrap();
        let back: LiveEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, event);

        let health = ProviderHealthSnapshot {
            account_id: "anth_primary".into(),
            provider_id: "anthropic".into(),
            label: "Anthropic Primary".into(),
            enabled: true,
            circuit_state: CircuitState::HalfOpen,
            consecutive_failures: 1,
            cooldown_until: None,
            last_success_at: Some(now),
            last_failure_at: Some(now),
            last_error: Some("HTTP 529 overloaded".into()),
            avg_latency_ms: Some(420.5),
            requests_last_minute: 12,
            tokens_last_minute: 48_000,
            daily_spend_usd: 3.75,
            quota_remaining_pct: Some(82.0),
        };
        let h_json = serde_json::to_string(&health).unwrap();
        let h_back: ProviderHealthSnapshot = serde_json::from_str(&h_json).unwrap();
        assert_eq!(h_back, health);

        let status = GatewayStatus {
            running: true,
            version: "1.0.0".into(),
            host: "127.0.0.1".into(),
            port: 3456,
            uptime_secs: 3600,
            started_at: now,
            active_requests: 2,
            total_requests: 1500,
            active_providers: 6,
            healthy_providers: 5,
            active_profile_id: Some("claude-code".into()),
            mcp_enabled: true,
            a2a_enabled: false,
        };
        let s_json = serde_json::to_string(&status).unwrap();
        let s_back: GatewayStatus = serde_json::from_str(&s_json).unwrap();
        assert_eq!(s_back, status);

        let preset = PresetDefinition {
            id: "coding-pro".into(),
            name: "Coding Pro".into(),
            description: "Opus for reasoning, Sonnet default, Gemini for long context".into(),
            category: "coding".into(),
            tags: vec!["claude-code".into(), "hybrid".into()],
            scenarios: ScenarioRoutingConfig {
                default: Some("anthropic,claude-sonnet-4-6".into()),
                think: Some("anthropic,claude-opus-4-6(high)".into()),
                long_context: Some("google,gemini-2.5-pro".into()),
                ..Default::default()
            },
            combos: vec![],
            rules: vec![],
            resilience: Some(ResilienceConfig::default()),
            author: Some("Ultimate Router".into()),
            version: "1.0.0".into(),
        };
        let p_json = serde_json::to_string(&preset).unwrap();
        let p_back: PresetDefinition = serde_json::from_str(&p_json).unwrap();
        assert_eq!(p_back, preset);

        let id1 = new_request_id();
        let id2 = new_request_id();
        assert!(id1.starts_with("req_"));
        assert_eq!(id1.len(), 36);
        assert_ne!(id1, id2);
    }
}
