//! Three-layer resilience engine inspired by OmniRoute and 9router.
//!
//! Protects upstream traffic with three orthogonal fault-isolation layers:
//! 1. **Layer 1 — Provider Circuit Breaker** (`Closed -> Degraded -> Open -> HalfOpen`)
//!    tracking consecutive failures, rolling error rate, EWMA latency, and transition timestamps.
//! 2. **Layer 2 — Account / Connection Cooldown** with exponential backoff
//!    (`cooldown_base_secs * 2^streak`, capped at `cooldown_max_secs`) or exact upstream
//!    `Retry-After` / reset timestamps on HTTP 429.
//! 3. **Layer 3 — Per-Model Lockout** keyed by `(account_id, model)` on HTTP 404/400
//!    unsupported model or per-model quota exhaustion so sibling models on the same account
//!    remain unaffected.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use ur_core::{CircuitState, ProviderAccountConfig, ProviderHealthSnapshot, ResilienceConfig};
use ur_providers::ProviderRegistry;

/// EWMA smoothing factor for latency tracking (`0 < alpha <= 1`).
const LATENCY_EWMA_ALPHA: f64 = 0.25;

/// Maximum number of recent outcomes kept in the rolling provider error-rate window.
const ROLLING_WINDOW_MAX_SAMPLES: usize = 100;

/// Rolling error-rate window horizon in seconds.
const ROLLING_WINDOW_SECS: i64 = 300;

/// Sliding RPM/TPM rate-limit window duration in seconds.
const RATE_WINDOW_SECS: i64 = 60;

/// Rolling error-rate threshold (with minimum sample count) that transitions `Closed -> Degraded`.
const DEGRADED_ERROR_RATE_THRESHOLD: f64 = 0.35;

/// Minimum samples in rolling window before rolling error rate alone triggers `Degraded`.
const DEGRADED_MIN_SAMPLES: usize = 4;

/// Default per-model lockout duration (seconds) when upstream returns 404/400 unsupported model
/// without an explicit `Retry-After`.
const DEFAULT_MODEL_LOCKOUT_SECS: u64 = 300;

/// 4-state provider circuit breaker state (Layer 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderCircuitState {
    #[default]
    Closed,
    Degraded,
    Open,
    HalfOpen,
}

impl ProviderCircuitState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Degraded => "degraded",
            Self::Open => "open",
            Self::HalfOpen => "half-open",
        }
    }
}

impl fmt::Display for ProviderCircuitState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ProviderCircuitState> for CircuitState {
    fn from(state: ProviderCircuitState) -> Self {
        match state {
            ProviderCircuitState::Closed | ProviderCircuitState::Degraded => CircuitState::Closed,
            ProviderCircuitState::Open => CircuitState::Open,
            ProviderCircuitState::HalfOpen => CircuitState::HalfOpen,
        }
    }
}

/// Detailed telemetry snapshot of a provider's Layer 1 circuit breaker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderCircuitInfo {
    pub provider_id: String,
    pub state: ProviderCircuitState,
    pub consecutive_failures: u32,
    pub consecutive_successes: u32,
    pub rolling_error_rate: f64,
    pub rolling_samples: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ewma_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_transition_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<DateTime<Utc>>,
}

/// Active Layer 3 per-model lockout record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLockoutInfo {
    pub account_id: String,
    pub model: String,
    pub locked_until: DateTime<Utc>,
    pub reason: String,
}

/// Live sliding-window usage and health metrics for a single account.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AccountUsageWindow {
    pub requests_last_minute: u64,
    pub tokens_last_minute: u64,
    pub daily_spend_usd: f64,
    pub total_requests: u64,
    pub active_inflight: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_request_in_window: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
}

/// Internal classification determining which resilience layer(s) handle an upstream failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureScope {
    RequestOnly,
    /// Layer 3: isolate `(account_id, model)` only without poisoning other models or provider circuit.
    ModelLockout,
    /// Layer 2: isolate `account_id` via exponential backoff or `Retry-After` without tripping provider circuit.
    AccountCooldown,
    /// Layer 1 (+ transient account metadata): provider-level outage / 5xx / transport error.
    ProviderOutage,
}

#[derive(Debug, Clone)]
struct ProviderCircuitEntry {
    state: ProviderCircuitState,
    consecutive_failures: u32,
    consecutive_successes: u32,
    recent_outcomes: VecDeque<(DateTime<Utc>, bool)>,
    latency_ewma_ms: Option<f64>,
    last_error: Option<String>,
    last_failure_at: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    last_transition_at: DateTime<Utc>,
    opened_at: Option<DateTime<Utc>>,
}

impl ProviderCircuitEntry {
    fn new(now: DateTime<Utc>) -> Self {
        Self {
            state: ProviderCircuitState::Closed,
            consecutive_failures: 0,
            consecutive_successes: 0,
            recent_outcomes: VecDeque::new(),
            latency_ewma_ms: None,
            last_error: None,
            last_failure_at: None,
            last_success_at: None,
            last_transition_at: now,
            opened_at: None,
        }
    }

    fn prune_outcomes(&mut self, now: DateTime<Utc>) {
        let cutoff = now - Duration::seconds(ROLLING_WINDOW_SECS);
        while let Some(&(ts, _)) = self.recent_outcomes.front() {
            if ts < cutoff {
                self.recent_outcomes.pop_front();
            } else {
                break;
            }
        }
        while self.recent_outcomes.len() > ROLLING_WINDOW_MAX_SAMPLES {
            self.recent_outcomes.pop_front();
        }
    }

    fn push_outcome(&mut self, now: DateTime<Utc>, ok: bool) {
        self.recent_outcomes.push_back((now, ok));
        self.prune_outcomes(now);
    }

    fn rolling_error_rate(&self, now: DateTime<Utc>) -> (f64, usize) {
        let cutoff = now - Duration::seconds(ROLLING_WINDOW_SECS);
        let mut total = 0usize;
        let mut failures = 0usize;
        for &(ts, ok) in &self.recent_outcomes {
            if ts >= cutoff {
                total += 1;
                if !ok {
                    failures += 1;
                }
            }
        }
        if total == 0 {
            (0.0, 0)
        } else {
            (failures as f64 / total as f64, total)
        }
    }

    fn effective_state(&self, reset_secs: u64, now: DateTime<Utc>) -> ProviderCircuitState {
        if self.state == ProviderCircuitState::Open
            && let Some(opened_at) = self.opened_at
            && now >= opened_at + Duration::seconds(reset_secs as i64)
        {
            return ProviderCircuitState::HalfOpen;
        }
        self.state
    }

    fn maybe_advance_to_half_open(&mut self, reset_secs: u64, now: DateTime<Utc>) {
        if self.state == ProviderCircuitState::Open
            && let Some(opened_at) = self.opened_at
            && now >= opened_at + Duration::seconds(reset_secs as i64)
        {
            self.state = ProviderCircuitState::HalfOpen;
            self.last_transition_at = now;
        }
    }
}

#[derive(Debug, Clone, Default)]
struct AccountEntry {
    consecutive_failures: u32,
    cooldown_streak: u32,
    cooldown_until: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    last_failure_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    latency_ewma_ms: Option<f64>,
    rate_window: VecDeque<(DateTime<Utc>, u64)>,
    daily_spend_date: Option<NaiveDate>,
    daily_spend_usd: f64,
    total_requests: u64,
    active_inflight: u32,
}

impl AccountEntry {
    fn prune_window(&mut self, now: DateTime<Utc>) {
        let cutoff = now - Duration::seconds(RATE_WINDOW_SECS);
        while let Some(&(ts, _)) = self.rate_window.front() {
            if ts < cutoff {
                self.rate_window.pop_front();
            } else {
                break;
            }
        }
    }

    fn roll_day_if_needed(&mut self, now: DateTime<Utc>) {
        let today = now.date_naive();
        if self.daily_spend_date != Some(today) {
            self.daily_spend_date = Some(today);
            self.daily_spend_usd = 0.0;
        }
    }

    fn active_cooldown(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        self.cooldown_until.filter(|&until| until > now)
    }

    fn window_stats(&self, now: DateTime<Utc>) -> (u64, u64, Option<DateTime<Utc>>) {
        let cutoff = now - Duration::seconds(RATE_WINDOW_SECS);
        let mut reqs = 0u64;
        let mut tokens = 0u64;
        let mut oldest: Option<DateTime<Utc>> = None;
        for &(ts, tok) in &self.rate_window {
            if ts >= cutoff {
                reqs = reqs.saturating_add(1);
                tokens = tokens.saturating_add(tok);
                if oldest.is_none() {
                    oldest = Some(ts);
                }
            }
        }
        (reqs, tokens, oldest)
    }

    fn effective_daily_spend(&self, now: DateTime<Utc>) -> f64 {
        if self.daily_spend_date == Some(now.date_naive()) {
            self.daily_spend_usd
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone)]
struct ModelLockoutEntry {
    locked_until: DateTime<Utc>,
    reason: String,
}

#[derive(Debug)]
struct ResilienceInner {
    config: ResilienceConfig,
    providers: HashMap<String, ProviderCircuitEntry>,
    accounts: HashMap<String, AccountEntry>,
    model_lockouts: HashMap<(String, String), ModelLockoutEntry>,
    /// Last successful timestamp keyed by `(canonical_provider, account_id, normalized_model)` for LKGP.
    target_last_success: HashMap<(String, String, String), DateTime<Utc>>,
}

impl ResilienceInner {
    fn new(config: ResilienceConfig) -> Self {
        Self {
            config,
            providers: HashMap::new(),
            accounts: HashMap::new(),
            model_lockouts: HashMap::new(),
            target_last_success: HashMap::new(),
        }
    }
}

/// Thread-safe 3-layer Resilience Engine (`parking_lot::RwLock`).
#[derive(Debug)]
pub struct ResilienceTracker {
    inner: RwLock<ResilienceInner>,
}

impl Default for ResilienceTracker {
    fn default() -> Self {
        Self::new(ResilienceConfig::default())
    }
}

impl ResilienceTracker {
    /// Create a new `ResilienceTracker` with the supplied configuration.
    pub fn new(config: ResilienceConfig) -> Self {
        Self {
            inner: RwLock::new(ResilienceInner::new(config)),
        }
    }

    /// Return a copy of the active `ResilienceConfig`.
    pub fn config(&self) -> ResilienceConfig {
        self.inner.read().config.clone()
    }

    /// Hot-reload resilience thresholds without discarding accumulated state.
    pub fn update_config(&self, config: ResilienceConfig) {
        self.inner.write().config = config;
    }

    /// Record a successful upstream execution across all 3 resilience layers.
    pub fn record_success(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        latency_ms: u64,
        tokens: u64,
        cost_usd: f64,
    ) {
        self.record_success_at(
            provider_id,
            account_id,
            model,
            latency_ms,
            tokens,
            cost_usd,
            Utc::now(),
        );
    }

    /// Timestamp-injectable variant of [`Self::record_success`] (ideal for deterministic tests).
    #[allow(clippy::too_many_arguments)]
    pub fn record_success_at(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        latency_ms: u64,
        tokens: u64,
        cost_usd: f64,
        now: DateTime<Utc>,
    ) {
        let pkey = canonical_provider_key(provider_id);
        let mkey = normalize_model_key(model);
        let mut guard = self.inner.write();

        // Layer 1: Provider circuit breaker closes on success and updates EWMA latency.
        let circuit = guard
            .providers
            .entry(pkey.clone())
            .or_insert_with(|| ProviderCircuitEntry::new(now));
        circuit.consecutive_failures = 0;
        circuit.consecutive_successes = circuit.consecutive_successes.saturating_add(1);
        circuit.last_success_at = Some(now);
        circuit.latency_ewma_ms = Some(update_ewma(circuit.latency_ewma_ms, latency_ms as f64));
        circuit.push_outcome(now, true);
        if circuit.state != ProviderCircuitState::Closed {
            circuit.state = ProviderCircuitState::Closed;
            circuit.opened_at = None;
            circuit.last_transition_at = now;
        }

        // Layer 2: Account cooldown cleared & usage/spend updated.
        if !account_id.is_empty() {
            let acc = guard.accounts.entry(account_id.to_string()).or_default();
            acc.consecutive_failures = 0;
            acc.cooldown_streak = 0;
            acc.cooldown_until = None;
            acc.last_success_at = Some(now);
            acc.latency_ewma_ms = Some(update_ewma(acc.latency_ewma_ms, latency_ms as f64));
            acc.prune_window(now);
            acc.rate_window.push_back((now, tokens));
            acc.roll_day_if_needed(now);
            acc.daily_spend_usd += cost_usd.max(0.0);
            acc.total_requests = acc.total_requests.saturating_add(1);

            // Layer 3: Any prior lockout on this (account_id, model) is cleared on success.
            if !mkey.is_empty() {
                guard
                    .model_lockouts
                    .remove(&(account_id.to_string(), mkey.clone()));
            }
        }

        // Track LKGP timestamp for this target.
        guard
            .target_last_success
            .insert((pkey, account_id.to_string(), mkey), now);
    }

    /// Record an upstream failure and route it to the appropriate resilience layer(s).
    pub fn record_failure(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        status_code: Option<u16>,
        retry_after_secs: Option<u64>,
        error_msg: &str,
    ) {
        self.record_failure_at(
            provider_id,
            account_id,
            model,
            status_code,
            retry_after_secs,
            error_msg,
            Utc::now(),
        );
    }

    /// Timestamp-injectable variant of [`Self::record_failure`].
    #[allow(clippy::too_many_arguments)]
    pub fn record_failure_at(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        status_code: Option<u16>,
        retry_after_secs: Option<u64>,
        error_msg: &str,
        now: DateTime<Utc>,
    ) {
        let scope = classify_failure(status_code, error_msg);
        let pkey = canonical_provider_key(provider_id);
        let mkey = normalize_model_key(model);

        let mut guard = self.inner.write();
        let cfg = guard.config.clone();
        let failure_threshold = cfg.circuit_breaker_failure_threshold.max(1);
        let degraded_threshold = (failure_threshold / 2).max(1);
        let reset_secs = cfg.circuit_breaker_reset_secs;

        match scope {
            FailureScope::RequestOnly => {}
            FailureScope::ModelLockout => {
                // Layer 3 ONLY: isolate (account_id, model) without poisoning sibling models
                // on the same account or tripping the provider-wide circuit breaker.
                if !mkey.is_empty() {
                    let duration = retry_after_secs
                        .unwrap_or(cfg.cooldown_max_secs.max(DEFAULT_MODEL_LOCKOUT_SECS))
                        .max(1);
                    guard.model_lockouts.insert(
                        (account_id.to_string(), mkey),
                        ModelLockoutEntry {
                            locked_until: now + Duration::seconds(duration as i64),
                            reason: error_msg.to_string(),
                        },
                    );
                }
            }
            FailureScope::AccountCooldown => {
                // Layer 2: Per-account exponential backoff or exact Retry-After on 429 / auth errors.
                if !account_id.is_empty() {
                    let acc = guard.accounts.entry(account_id.to_string()).or_default();
                    acc.consecutive_failures = acc.consecutive_failures.saturating_add(1);
                    acc.last_failure_at = Some(now);
                    acc.last_error = Some(error_msg.to_string());

                    let backoff_secs = match retry_after_secs {
                        Some(exact) => exact.max(1),
                        None => compute_exponential_backoff_secs(
                            cfg.cooldown_base_secs,
                            cfg.cooldown_max_secs,
                            acc.cooldown_streak,
                        ),
                    };
                    acc.cooldown_streak = acc.cooldown_streak.saturating_add(1);
                    acc.cooldown_until = Some(now + Duration::seconds(backoff_secs as i64));
                }
            }
            FailureScope::ProviderOutage => {
                // Layer 1: Provider Circuit Breaker state machine.
                let circuit = guard
                    .providers
                    .entry(pkey)
                    .or_insert_with(|| ProviderCircuitEntry::new(now));
                circuit.maybe_advance_to_half_open(reset_secs, now);
                circuit.consecutive_failures = circuit.consecutive_failures.saturating_add(1);
                circuit.consecutive_successes = 0;
                circuit.last_failure_at = Some(now);
                circuit.last_error = Some(error_msg.to_string());
                circuit.push_outcome(now, false);

                let (error_rate, sample_count) = circuit.rolling_error_rate(now);
                let prev_state = circuit.state;

                let next_state = match prev_state {
                    ProviderCircuitState::HalfOpen => {
                        // HalfOpen probe failed -> immediately re-open circuit.
                        circuit.opened_at = Some(now);
                        ProviderCircuitState::Open
                    }
                    ProviderCircuitState::Open => {
                        circuit.opened_at = Some(now);
                        ProviderCircuitState::Open
                    }
                    ProviderCircuitState::Closed | ProviderCircuitState::Degraded => {
                        if circuit.consecutive_failures >= failure_threshold {
                            circuit.opened_at = Some(now);
                            ProviderCircuitState::Open
                        } else if circuit.consecutive_failures >= degraded_threshold
                            || (sample_count >= DEGRADED_MIN_SAMPLES
                                && error_rate >= DEGRADED_ERROR_RATE_THRESHOLD)
                        {
                            ProviderCircuitState::Degraded
                        } else {
                            ProviderCircuitState::Closed
                        }
                    }
                };

                if next_state != prev_state {
                    circuit.state = next_state;
                    circuit.last_transition_at = now;
                }

                // Update account-level telemetry (and apply exact retry_after if upstream sent one).
                if !account_id.is_empty() {
                    let acc = guard.accounts.entry(account_id.to_string()).or_default();
                    acc.consecutive_failures = acc.consecutive_failures.saturating_add(1);
                    acc.last_failure_at = Some(now);
                    acc.last_error = Some(error_msg.to_string());
                    if let Some(exact) = retry_after_secs {
                        acc.cooldown_until = Some(now + Duration::seconds(exact.max(1) as i64));
                    }
                }
            }
        }
    }

    /// Set an exact cooldown reset timestamp on an account (e.g. from upstream `x-ratelimit-reset`).
    pub fn record_cooldown_until(&self, account_id: &str, until: DateTime<Utc>, error_msg: &str) {
        if account_id.is_empty() {
            return;
        }
        let now = Utc::now();
        let mut guard = self.inner.write();
        let acc = guard.accounts.entry(account_id.to_string()).or_default();
        acc.consecutive_failures = acc.consecutive_failures.saturating_add(1);
        acc.cooldown_streak = acc.cooldown_streak.saturating_add(1);
        acc.cooldown_until = Some(until);
        acc.last_failure_at = Some(now);
        acc.last_error = Some(error_msg.to_string());
    }

    /// Explicitly lock `(account_id, model)` for `duration_secs` (Layer 3).
    pub fn lock_model(&self, account_id: &str, model: &str, duration_secs: u64, reason: &str) {
        self.lock_model_at(account_id, model, duration_secs, reason, Utc::now());
    }

    /// Timestamp-injectable variant of [`Self::lock_model`].
    pub fn lock_model_at(
        &self,
        account_id: &str,
        model: &str,
        duration_secs: u64,
        reason: &str,
        now: DateTime<Utc>,
    ) {
        let mkey = normalize_model_key(model);
        if mkey.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        guard.model_lockouts.insert(
            (account_id.to_string(), mkey),
            ModelLockoutEntry {
                locked_until: now + Duration::seconds(duration_secs.max(1) as i64),
                reason: reason.to_string(),
            },
        );
    }

    /// Check whether `(provider_id, account_id, model)` is currently eligible to serve traffic
    /// across all 3 resilience layers.
    pub fn is_available(&self, provider_id: &str, account_id: &str, model: &str) -> bool {
        self.is_available_at(provider_id, account_id, model, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::is_available`].
    pub fn is_available_at(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        now: DateTime<Utc>,
    ) -> bool {
        // Layer 1: Provider circuit breaker (automatically promotes Open -> HalfOpen after reset_secs).
        let circuit_state = self.provider_circuit_state_at(provider_id, now);
        if circuit_state == ProviderCircuitState::Open {
            return false;
        }

        let guard = self.inner.read();

        // Layer 2: Account cooldown.
        if !account_id.is_empty()
            && let Some(acc) = guard.accounts.get(account_id)
            && acc.active_cooldown(now).is_some()
        {
            return false;
        }

        // Layer 3: Per-model lockout.
        let mkey = normalize_model_key(model);
        if !mkey.is_empty()
            && let Some(lockout) = guard.model_lockouts.get(&(account_id.to_string(), mkey))
            && lockout.locked_until > now
        {
            return false;
        }

        true
    }

    /// Query the current Layer 1 provider circuit state (advancing `Open -> HalfOpen` if elapsed).
    pub fn provider_circuit_state(&self, provider_id: &str) -> ProviderCircuitState {
        self.provider_circuit_state_at(provider_id, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::provider_circuit_state`].
    pub fn provider_circuit_state_at(
        &self,
        provider_id: &str,
        now: DateTime<Utc>,
    ) -> ProviderCircuitState {
        let pkey = canonical_provider_key(provider_id);
        let needs_transition = {
            let guard = self.inner.read();
            let Some(entry) = guard.providers.get(&pkey) else {
                return ProviderCircuitState::Closed;
            };
            let effective = entry.effective_state(guard.config.circuit_breaker_reset_secs, now);
            if effective == entry.state {
                return effective;
            }
            true
        };

        if needs_transition {
            let mut guard = self.inner.write();
            let reset_secs = guard.config.circuit_breaker_reset_secs;
            if let Some(entry) = guard.providers.get_mut(&pkey) {
                entry.maybe_advance_to_half_open(reset_secs, now);
                return entry.state;
            }
        }
        ProviderCircuitState::Closed
    }

    /// Return detailed Layer 1 circuit breaker telemetry for a provider.
    pub fn provider_circuit_info(&self, provider_id: &str) -> ProviderCircuitInfo {
        self.provider_circuit_info_at(provider_id, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::provider_circuit_info`].
    pub fn provider_circuit_info_at(
        &self,
        provider_id: &str,
        now: DateTime<Utc>,
    ) -> ProviderCircuitInfo {
        let state = self.provider_circuit_state_at(provider_id, now);
        let pkey = canonical_provider_key(provider_id);
        let guard = self.inner.read();
        if let Some(entry) = guard.providers.get(&pkey) {
            let (rolling_error_rate, rolling_samples) = entry.rolling_error_rate(now);
            ProviderCircuitInfo {
                provider_id: provider_id.to_string(),
                state,
                consecutive_failures: entry.consecutive_failures,
                consecutive_successes: entry.consecutive_successes,
                rolling_error_rate,
                rolling_samples,
                latency_ewma_ms: entry.latency_ewma_ms,
                last_error: entry.last_error.clone(),
                last_failure_at: entry.last_failure_at,
                last_success_at: entry.last_success_at,
                last_transition_at: entry.last_transition_at,
                opened_at: entry.opened_at,
            }
        } else {
            ProviderCircuitInfo {
                provider_id: provider_id.to_string(),
                state: ProviderCircuitState::Closed,
                consecutive_failures: 0,
                consecutive_successes: 0,
                rolling_error_rate: 0.0,
                rolling_samples: 0,
                latency_ewma_ms: None,
                last_error: None,
                last_failure_at: None,
                last_success_at: None,
                last_transition_at: now,
                opened_at: None,
            }
        }
    }

    /// Provider-level EWMA latency in milliseconds, if observed.
    pub fn provider_latency_ewma_ms(&self, provider_id: &str) -> Option<f64> {
        let pkey = canonical_provider_key(provider_id);
        self.inner
            .read()
            .providers
            .get(&pkey)
            .and_then(|e| e.latency_ewma_ms)
    }

    /// Account-level EWMA latency in milliseconds, if observed.
    pub fn account_latency_ewma_ms(&self, account_id: &str) -> Option<f64> {
        self.inner
            .read()
            .accounts
            .get(account_id)
            .and_then(|e| e.latency_ewma_ms)
    }

    /// Active cooldown expiry timestamp for an account, if currently cooled down.
    pub fn account_cooldown_until(&self, account_id: &str) -> Option<DateTime<Utc>> {
        self.account_cooldown_until_at(account_id, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::account_cooldown_until`].
    pub fn account_cooldown_until_at(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        self.inner
            .read()
            .accounts
            .get(account_id)
            .and_then(|e| e.active_cooldown(now))
    }

    /// Returns `true` if `(account_id, model)` is currently locked out (Layer 3).
    pub fn is_model_locked(&self, account_id: &str, model: &str) -> bool {
        self.is_model_locked_at(account_id, model, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::is_model_locked`].
    pub fn is_model_locked_at(&self, account_id: &str, model: &str, now: DateTime<Utc>) -> bool {
        let mkey = normalize_model_key(model);
        if mkey.is_empty() {
            return false;
        }
        self.inner
            .read()
            .model_lockouts
            .get(&(account_id.to_string(), mkey))
            .is_some_and(|e| e.locked_until > now)
    }

    /// Return all currently active Layer 3 per-model lockouts.
    pub fn active_model_lockouts(&self) -> Vec<ModelLockoutInfo> {
        let now = Utc::now();
        self.inner
            .read()
            .model_lockouts
            .iter()
            .filter(|(_, entry)| entry.locked_until > now)
            .map(|((account_id, model), entry)| ModelLockoutInfo {
                account_id: account_id.clone(),
                model: model.clone(),
                locked_until: entry.locked_until,
                reason: entry.reason.clone(),
            })
            .collect()
    }

    /// Return sliding-window usage and spend metrics for an account.
    pub fn account_usage_window(&self, account_id: &str) -> AccountUsageWindow {
        self.account_usage_window_at(account_id, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::account_usage_window`].
    pub fn account_usage_window_at(
        &self,
        account_id: &str,
        now: DateTime<Utc>,
    ) -> AccountUsageWindow {
        let guard = self.inner.read();
        let Some(acc) = guard.accounts.get(account_id) else {
            return AccountUsageWindow::default();
        };
        let (reqs, tokens, oldest) = acc.window_stats(now);
        AccountUsageWindow {
            requests_last_minute: reqs,
            tokens_last_minute: tokens,
            daily_spend_usd: acc.effective_daily_spend(now),
            total_requests: acc.total_requests,
            active_inflight: acc.active_inflight,
            avg_latency_ms: acc.latency_ewma_ms,
            last_success_at: acc.last_success_at,
            last_failure_at: acc.last_failure_at,
            oldest_request_in_window: oldest,
            cooldown_until: acc.active_cooldown(now),
        }
    }

    /// Increment the active in-flight request counter for an account (used by P2C load awareness).
    pub fn record_inflight_start(&self, account_id: &str) {
        if account_id.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        let acc = guard.accounts.entry(account_id.to_string()).or_default();
        acc.active_inflight = acc.active_inflight.saturating_add(1);
    }

    /// Decrement the active in-flight request counter for an account.
    pub fn record_inflight_end(&self, account_id: &str) {
        if account_id.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        if let Some(acc) = guard.accounts.get_mut(account_id) {
            acc.active_inflight = acc.active_inflight.saturating_sub(1);
        }
    }

    /// Lookup the most recent successful timestamp for a `(provider_id, account_id, model)` target.
    pub fn last_success_for_target(
        &self,
        provider_id: &str,
        account_id: Option<&str>,
        model: &str,
    ) -> Option<DateTime<Utc>> {
        let pkey = canonical_provider_key(provider_id);
        let mkey = normalize_model_key(model);
        let guard = self.inner.read();
        let aid = account_id.unwrap_or("");
        guard
            .target_last_success
            .get(&(pkey.clone(), aid.to_string(), mkey))
            .copied()
            .or_else(|| {
                if !aid.is_empty() {
                    guard.accounts.get(aid).and_then(|a| a.last_success_at)
                } else {
                    guard.providers.get(&pkey).and_then(|p| p.last_success_at)
                }
            })
    }

    /// Manually reset a provider's Layer 1 circuit breaker back to `Closed`.
    pub fn reset_circuit(&self, provider_id: &str) {
        let pkey = canonical_provider_key(provider_id);
        let now = Utc::now();
        let mut guard = self.inner.write();
        if let Some(circuit) = guard.providers.get_mut(&pkey) {
            circuit.state = ProviderCircuitState::Closed;
            circuit.consecutive_failures = 0;
            circuit.opened_at = None;
            circuit.last_transition_at = now;
            circuit.recent_outcomes.clear();
        }
    }

    /// Clear cooldown and per-model lockouts for a specific account.
    pub fn reset_account(&self, account_id: &str) {
        let mut guard = self.inner.write();
        if let Some(acc) = guard.accounts.get_mut(account_id) {
            acc.consecutive_failures = 0;
            acc.cooldown_streak = 0;
            acc.cooldown_until = None;
        }
        guard.model_lockouts.retain(|(aid, _), _| aid != account_id);
    }

    /// Reset all circuit breakers, cooldowns, lockouts, and runtime counters.
    pub fn reset_all(&self) {
        let mut guard = self.inner.write();
        guard.providers.clear();
        guard.accounts.clear();
        guard.model_lockouts.clear();
        guard.target_last_success.clear();
    }

    /// Produce live `ProviderHealthSnapshot` records for all configured provider accounts.
    pub fn health_snapshots(
        &self,
        accounts: &[ProviderAccountConfig],
    ) -> Vec<ProviderHealthSnapshot> {
        self.health_snapshots_at(accounts, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::health_snapshots`].
    pub fn health_snapshots_at(
        &self,
        accounts: &[ProviderAccountConfig],
        now: DateTime<Utc>,
    ) -> Vec<ProviderHealthSnapshot> {
        // Advance any expired Open circuits before reading snapshot details.
        for acc in accounts {
            let _ = self.provider_circuit_state_at(&acc.provider_id, now);
        }

        let guard = self.inner.read();
        let reset_secs = guard.config.circuit_breaker_reset_secs;

        accounts
            .iter()
            .map(|account| {
                let pkey = canonical_provider_key(&account.provider_id);
                let prov = guard.providers.get(&pkey);
                let acc = guard.accounts.get(&account.id);

                let provider_state = prov
                    .map(|p| p.effective_state(reset_secs, now))
                    .unwrap_or(ProviderCircuitState::Closed);

                let (reqs_last_min, tokens_last_min, _) =
                    acc.map(|a| a.window_stats(now)).unwrap_or((0, 0, None));
                let daily_spend = acc.map(|a| a.effective_daily_spend(now)).unwrap_or(0.0);

                let quota_remaining_pct = compute_quota_remaining_pct(
                    account,
                    reqs_last_min,
                    tokens_last_min,
                    daily_spend,
                );

                let consecutive_failures = acc
                    .map(|a| a.consecutive_failures)
                    .unwrap_or(0)
                    .max(prov.map(|p| p.consecutive_failures).unwrap_or(0));

                let avg_latency_ms = acc
                    .and_then(|a| a.latency_ewma_ms)
                    .or_else(|| prov.and_then(|p| p.latency_ewma_ms));

                let last_success_at = acc
                    .and_then(|a| a.last_success_at)
                    .or_else(|| prov.and_then(|p| p.last_success_at));

                let last_failure_at = acc
                    .and_then(|a| a.last_failure_at)
                    .or_else(|| prov.and_then(|p| p.last_failure_at));

                let last_error = acc
                    .and_then(|a| a.last_error.clone())
                    .or_else(|| prov.and_then(|p| p.last_error.clone()));

                ProviderHealthSnapshot {
                    account_id: account.id.clone(),
                    provider_id: account.provider_id.clone(),
                    label: account.label.clone(),
                    enabled: account.enabled,
                    circuit_state: provider_state.into(),
                    consecutive_failures,
                    cooldown_until: acc.and_then(|a| a.active_cooldown(now)),
                    last_success_at,
                    last_failure_at,
                    last_error,
                    avg_latency_ms,
                    requests_last_minute: reqs_last_min,
                    tokens_last_minute: tokens_last_min,
                    daily_spend_usd: daily_spend,
                    quota_remaining_pct,
                }
            })
            .collect()
    }
}

/// Parse an HTTP `Retry-After` header value (delta seconds or RFC 2822 / RFC 3339 date)
/// into seconds from `now`.
pub fn parse_retry_after_header(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        let diff = dt
            .with_timezone(&Utc)
            .signed_duration_since(now)
            .num_seconds();
        return Some(diff.max(0) as u64);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let diff = dt
            .with_timezone(&Utc)
            .signed_duration_since(now)
            .num_seconds();
        return Some(diff.max(0) as u64);
    }
    None
}

/// Normalize a provider ID or alias to its canonical lowercase key via `ProviderRegistry::global()`.
pub(crate) fn canonical_provider_key(provider_id: &str) -> String {
    let trimmed = provider_id.trim();
    if let Some(canonical) = ProviderRegistry::global().resolve_canonical_id(trimmed) {
        canonical.to_ascii_lowercase()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

/// Returns `true` if two provider IDs/aliases refer to the same provider.
pub(crate) fn providers_match(a: &str, b: &str) -> bool {
    if a.trim().eq_ignore_ascii_case(b.trim()) {
        return true;
    }
    canonical_provider_key(a) == canonical_provider_key(b)
}

fn normalize_model_key(model: &str) -> String {
    model.trim().to_ascii_lowercase()
}

fn update_ewma(prev: Option<f64>, sample: f64) -> f64 {
    match prev {
        Some(old) => LATENCY_EWMA_ALPHA * sample + (1.0 - LATENCY_EWMA_ALPHA) * old,
        None => sample,
    }
}

/// Exponential backoff: `base * 2^streak` capped at `max_secs` (minimum 1 second).
fn compute_exponential_backoff_secs(base_secs: u64, max_secs: u64, streak: u32) -> u64 {
    let base = base_secs.max(1);
    let max_cap = max_secs.max(base);
    let shift = streak.min(30);
    let factor = 1u64 << shift;
    base.saturating_mul(factor).min(max_cap)
}

fn classify_failure(status_code: Option<u16>, error_msg: &str) -> FailureScope {
    let lower = error_msg.to_ascii_lowercase();
    let mentions_model_quota = (lower.contains("per-model")
        || lower.contains("per model")
        || lower.contains("model quota")
        || lower.contains("model_quota")
        || lower.contains("model limit")
        || lower.contains("quota exhausted for model")
        || lower.contains("model rate limit"))
        || (lower.contains("model") && (lower.contains("quota") || lower.contains("exhausted")));

    let mentions_unsupported_model = lower.contains("model_not_found")
        || lower.contains("model not found")
        || lower.contains("unsupported model")
        || lower.contains("invalid model")
        || lower.contains("unknown model")
        || (lower.contains("model")
            && (lower.contains("does not exist") || lower.contains("model is not supported")))
        || lower.contains("deprecated model")
        || lower.contains("model_disabled")
        || lower.contains("no access to model");

    match status_code {
        // 404 always isolates (account, model) without poisoning sibling models.
        Some(404) => FailureScope::ModelLockout,
        // 400 with unsupported/invalid model or model-scoped error isolates (account, model).
        Some(400) if mentions_unsupported_model || mentions_model_quota => {
            FailureScope::ModelLockout
        }
        // A rejected prompt or malformed request says nothing about model availability.
        Some(400) => FailureScope::RequestOnly,
        // 429 with explicit per-model quota exhaustion locks just that model on the account.
        Some(429) if mentions_model_quota => FailureScope::ModelLockout,
        // Standard 429 or account auth/billing errors cool down only that account (Layer 2).
        Some(401 | 402 | 403 | 429) => FailureScope::AccountCooldown,
        // 5xx, 408 timeout, 529 overloaded, or transport/network failures (None / 0) hit Layer 1.
        _ => FailureScope::ProviderOutage,
    }
}

fn compute_quota_remaining_pct(
    account: &ProviderAccountConfig,
    reqs_last_min: u64,
    tokens_last_min: u64,
    daily_spend: f64,
) -> Option<f64> {
    let mut min_frac: Option<f64> = None;

    if let Some(rpm) = account.quota_rpm
        && rpm > 0
    {
        let frac = ((rpm as f64 - reqs_last_min as f64) / rpm as f64).clamp(0.0, 1.0);
        min_frac = Some(min_frac.map_or(frac, |cur| cur.min(frac)));
    }
    if let Some(tpm) = account.quota_tpm
        && tpm > 0
    {
        let frac = ((tpm as f64 - tokens_last_min as f64) / tpm as f64).clamp(0.0, 1.0);
        min_frac = Some(min_frac.map_or(frac, |cur| cur.min(frac)));
    }
    if let Some(budget) = account.daily_budget_usd
        && budget > 0.0
    {
        let frac = ((budget - daily_spend) / budget).clamp(0.0, 1.0);
        min_frac = Some(min_frac.map_or(frac, |cur| cur.min(frac)));
    }

    min_frac.map(|f| f * 100.0)
}
