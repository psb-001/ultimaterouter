//! Multi-account credential rotation and per-account quota enforcement (`AccountSelector`).
//!
//! Supports **Fill-First**, **Sticky Round-Robin** (9router `stickyRoundRobinLimit`),
//! **Weighted**, and **Least-Used** account selection while enforcing `quota_rpm`,
//! `quota_tpm`, `daily_budget_usd`, and 3-layer resilience availability.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use parking_lot::RwLock;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use ur_core::ProviderAccountConfig;

use crate::resilience::{ResilienceTracker, canonical_provider_key, providers_match};

/// Sliding RPM/TPM window duration in seconds.
const QUOTA_WINDOW_SECS: i64 = 60;

/// Multi-account selection policy for a provider with multiple configured credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum AccountSelectionPolicy {
    /// Saturate the highest-priority (lowest `priority` integer) healthy account before spilling over.
    #[default]
    FillFirst,
    /// Stick to one account for `sticky_limit` requests before rotating to the next healthy account
    /// (matching 9router's `stickyRoundRobinLimit`).
    StickyRoundRobin { sticky_limit: u32 },
    /// Probabilistic weighted selection proportional to each account's `weight`.
    Weighted,
    /// Pick the healthy account with the lowest request count in the current sliding window.
    LeastUsed,
}

/// Snapshot of an account's combined quota consumption across local tracking and `ResilienceTracker`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AccountQuotaSnapshot {
    pub account_id: String,
    pub requests_last_minute: u64,
    pub tokens_last_minute: u64,
    pub daily_spend_usd: f64,
    pub total_requests: u64,
    pub headroom_fraction: f64,
    pub window_utilization: f64,
    pub reset_in_secs: u64,
    pub within_quota: bool,
}

#[derive(Debug, Clone, Default)]
struct StickyRrState {
    current_account_id: Option<String>,
    consecutive_uses: u32,
    cursor: usize,
}

#[derive(Debug, Clone, Default)]
struct LocalAccountQuota {
    rate_window: VecDeque<(DateTime<Utc>, u64)>,
    daily_spend_date: Option<NaiveDate>,
    daily_spend_usd: f64,
    total_requests: u64,
}

impl LocalAccountQuota {
    fn prune(&mut self, now: DateTime<Utc>) {
        let cutoff = now - Duration::seconds(QUOTA_WINDOW_SECS);
        while let Some(&(ts, _)) = self.rate_window.front() {
            if ts < cutoff {
                self.rate_window.pop_front();
            } else {
                break;
            }
        }
    }

    fn roll_day(&mut self, now: DateTime<Utc>) {
        let today = now.date_naive();
        if self.daily_spend_date != Some(today) {
            self.daily_spend_date = Some(today);
            self.daily_spend_usd = 0.0;
        }
    }

    fn window_stats(&self, now: DateTime<Utc>) -> (u64, u64, Option<DateTime<Utc>>) {
        let cutoff = now - Duration::seconds(QUOTA_WINDOW_SECS);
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

#[derive(Debug, Default)]
struct AccountSelectorInner {
    sticky_rr: HashMap<String, StickyRrState>,
    quotas: HashMap<String, LocalAccountQuota>,
}

/// Thread-safe multi-account credential selector and sliding-window quota guard.
#[derive(Debug, Default)]
pub struct AccountSelector {
    inner: RwLock<AccountSelectorInner>,
}

impl AccountSelector {
    /// Create a new `AccountSelector`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record usage against an account's local RPM/TPM sliding window and UTC daily spend.
    ///
    /// Note: `AccountSelector` merges local counters with `ResilienceTracker` via `max(...)`
    /// so recording via either `ResilienceTracker::record_success` or `AccountSelector::record_usage`
    /// (or both for the same request) enforces quotas accurately without double-counting.
    pub fn record_usage(&self, account_id: &str, tokens: u64, cost_usd: f64) {
        self.record_usage_at(account_id, tokens, cost_usd, Utc::now());
    }

    /// Timestamp-injectable variant of [`Self::record_usage`].
    pub fn record_usage_at(
        &self,
        account_id: &str,
        tokens: u64,
        cost_usd: f64,
        now: DateTime<Utc>,
    ) {
        if account_id.is_empty() {
            return;
        }
        let mut guard = self.inner.write();
        let entry = guard.quotas.entry(account_id.to_string()).or_default();
        entry.prune(now);
        entry.rate_window.push_back((now, tokens));
        entry.roll_day(now);
        entry.daily_spend_usd += cost_usd.max(0.0);
        entry.total_requests = entry.total_requests.saturating_add(1);
    }

    /// Reset round-robin cursors and local quota windows.
    pub fn reset(&self) {
        let mut guard = self.inner.write();
        guard.sticky_rr.clear();
        guard.quotas.clear();
    }

    /// Inspect an account's effective quota consumption and remaining headroom.
    pub fn quota_snapshot(
        &self,
        account: &ProviderAccountConfig,
        resilience: &ResilienceTracker,
        estimated_tokens: u64,
    ) -> AccountQuotaSnapshot {
        self.quota_snapshot_at(account, resilience, estimated_tokens, Utc::now())
    }

    /// Timestamp-injectable variant of [`Self::quota_snapshot`].
    pub fn quota_snapshot_at(
        &self,
        account: &ProviderAccountConfig,
        resilience: &ResilienceTracker,
        estimated_tokens: u64,
        now: DateTime<Utc>,
    ) -> AccountQuotaSnapshot {
        let res_win = resilience.account_usage_window_at(&account.id, now);
        let (local_rpm, local_tpm, local_oldest, local_spend, local_total) = {
            let guard = self.inner.read();
            if let Some(local) = guard.quotas.get(&account.id) {
                let (r, t, o) = local.window_stats(now);
                (
                    r,
                    t,
                    o,
                    local.effective_daily_spend(now),
                    local.total_requests,
                )
            } else {
                (0, 0, None, 0.0, 0)
            }
        };

        let requests_last_minute = res_win.requests_last_minute.max(local_rpm);
        let tokens_last_minute = res_win.tokens_last_minute.max(local_tpm);
        let daily_spend_usd = res_win.daily_spend_usd.max(local_spend);
        let total_requests = res_win.total_requests.max(local_total);
        let oldest = match (res_win.oldest_request_in_window, local_oldest) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let within_quota = check_limits(
            account,
            requests_last_minute,
            tokens_last_minute,
            daily_spend_usd,
            estimated_tokens,
        );

        let headroom_fraction = compute_headroom_fraction(
            account,
            requests_last_minute,
            tokens_last_minute,
            daily_spend_usd,
        );
        let window_utilization = (1.0 - headroom_fraction).clamp(0.0, 1.0);

        let reset_in_secs = match oldest {
            Some(ts) => {
                let elapsed = now.signed_duration_since(ts).num_seconds().max(0);
                (QUOTA_WINDOW_SECS - elapsed).max(0) as u64
            }
            None => 0,
        };

        AccountQuotaSnapshot {
            account_id: account.id.clone(),
            requests_last_minute,
            tokens_last_minute,
            daily_spend_usd,
            total_requests,
            headroom_fraction,
            window_utilization,
            reset_in_secs,
            within_quota,
        }
    }

    /// Returns `true` if `account` has sufficient RPM, TPM, and daily budget for this request.
    pub fn is_within_quota(
        &self,
        account: &ProviderAccountConfig,
        resilience: &ResilienceTracker,
        estimated_tokens: u64,
    ) -> bool {
        self.quota_snapshot(account, resilience, estimated_tokens)
            .within_quota
    }

    /// Remaining quota headroom fraction in `0.0..=1.0` (`1.0` when unlimited or unused).
    pub fn headroom_fraction(
        &self,
        account: &ProviderAccountConfig,
        resilience: &ResilienceTracker,
    ) -> f64 {
        self.quota_snapshot(account, resilience, 0)
            .headroom_fraction
    }

    /// Seconds until the oldest entry in the 60-second sliding window expires (`0` if window is idle).
    pub fn reset_window_secs_remaining(
        &self,
        account: &ProviderAccountConfig,
        resilience: &ResilienceTracker,
    ) -> u64 {
        self.quota_snapshot(account, resilience, 0).reset_in_secs
    }

    /// Select the single best healthy, quota-eligible account for `(provider_id, model)`.
    #[allow(clippy::too_many_arguments)]
    pub fn select_account(
        &self,
        provider_id: &str,
        model: &str,
        accounts: &[ProviderAccountConfig],
        resilience: &ResilienceTracker,
        policy: AccountSelectionPolicy,
        estimated_tokens: u64,
        simulate: bool,
    ) -> Option<ProviderAccountConfig> {
        self.select_accounts(
            provider_id,
            model,
            accounts,
            resilience,
            policy,
            estimated_tokens,
            simulate,
        )
        .into_iter()
        .next()
    }

    /// Select and rank all enabled, healthy, quota-eligible accounts for `(provider_id, model)`
    /// according to `policy` (returning the primary choice first followed by failover backups).
    #[allow(clippy::too_many_arguments)]
    pub fn select_accounts(
        &self,
        provider_id: &str,
        model: &str,
        accounts: &[ProviderAccountConfig],
        resilience: &ResilienceTracker,
        policy: AccountSelectionPolicy,
        estimated_tokens: u64,
        simulate: bool,
    ) -> Vec<ProviderAccountConfig> {
        self.select_accounts_at(
            provider_id,
            model,
            accounts,
            resilience,
            policy,
            estimated_tokens,
            simulate,
            Utc::now(),
        )
    }

    /// Timestamp-injectable variant of [`Self::select_accounts`].
    #[allow(clippy::too_many_arguments)]
    pub fn select_accounts_at(
        &self,
        provider_id: &str,
        model: &str,
        accounts: &[ProviderAccountConfig],
        resilience: &ResilienceTracker,
        policy: AccountSelectionPolicy,
        estimated_tokens: u64,
        simulate: bool,
        now: DateTime<Utc>,
    ) -> Vec<ProviderAccountConfig> {
        // 1. Filter to enabled accounts matching this provider_id (supporting catalog aliases),
        //    passing all 3 resilience layers, non-expired unrefreshable OAuth, and quota checks.
        let mut eligible: Vec<ProviderAccountConfig> = accounts
            .iter()
            .filter(|acc| {
                if !acc.enabled || !providers_match(&acc.provider_id, provider_id) {
                    return false;
                }
                if is_unrefreshable_expired_oauth(acc, now) {
                    return false;
                }
                if !resilience.is_available_at(provider_id, &acc.id, model, now) {
                    return false;
                }
                self.quota_snapshot_at(acc, resilience, estimated_tokens, now)
                    .within_quota
            })
            .cloned()
            .collect();

        if eligible.is_empty() {
            return Vec::new();
        }

        // 2. If any eligible account explicitly supports `model` (or has an unrestricted empty
        //    `models` list), prefer those over accounts whose explicit allowlist excludes `model`.
        if !model.trim().is_empty() {
            let matching: Vec<ProviderAccountConfig> = eligible
                .iter()
                .filter(|acc| account_supports_model(acc, model))
                .cloned()
                .collect();
            if !matching.is_empty() {
                eligible = matching;
            }
        }

        // Canonical deterministic base ordering by (priority ascending, id ascending).
        eligible.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        match policy {
            AccountSelectionPolicy::FillFirst => eligible,
            AccountSelectionPolicy::StickyRoundRobin { sticky_limit } => {
                self.order_sticky_round_robin(provider_id, eligible, sticky_limit, simulate)
            }
            AccountSelectionPolicy::Weighted => order_weighted(eligible),
            AccountSelectionPolicy::LeastUsed => self.order_least_used(eligible, resilience, now),
        }
    }

    fn order_sticky_round_robin(
        &self,
        provider_id: &str,
        eligible: Vec<ProviderAccountConfig>,
        sticky_limit: u32,
        simulate: bool,
    ) -> Vec<ProviderAccountConfig> {
        let len = eligible.len();
        if len <= 1 {
            if !simulate && let Some(first) = eligible.first() {
                let pkey = canonical_provider_key(provider_id);
                let mut guard = self.inner.write();
                let st = guard.sticky_rr.entry(pkey).or_default();
                if st.current_account_id.as_deref() == Some(first.id.as_str()) {
                    st.consecutive_uses = st.consecutive_uses.saturating_add(1);
                } else {
                    st.current_account_id = Some(first.id.clone());
                    st.consecutive_uses = 1;
                    st.cursor = 0;
                }
            }
            return eligible;
        }

        let limit = sticky_limit.max(1);
        let pkey = canonical_provider_key(provider_id);

        let chosen_idx = if simulate {
            let guard = self.inner.read();
            let st = guard.sticky_rr.get(&pkey);
            compute_sticky_index(&eligible, st, limit).0
        } else {
            let mut guard = self.inner.write();
            let st = guard.sticky_rr.entry(pkey).or_default();
            let (idx, new_uses) = compute_sticky_index(&eligible, Some(st), limit);
            st.current_account_id = Some(eligible[idx].id.clone());
            st.consecutive_uses = new_uses;
            st.cursor = idx;
            idx
        };

        let mut rotated = Vec::with_capacity(len);
        for offset in 0..len {
            rotated.push(eligible[(chosen_idx + offset) % len].clone());
        }
        rotated
    }

    fn order_least_used(
        &self,
        mut eligible: Vec<ProviderAccountConfig>,
        resilience: &ResilienceTracker,
        now: DateTime<Utc>,
    ) -> Vec<ProviderAccountConfig> {
        eligible.sort_by(|a, b| {
            let snap_a = self.quota_snapshot_at(a, resilience, 0, now);
            let snap_b = self.quota_snapshot_at(b, resilience, 0, now);
            snap_a
                .requests_last_minute
                .cmp(&snap_b.requests_last_minute)
                .then_with(|| snap_a.total_requests.cmp(&snap_b.total_requests))
                .then_with(|| a.priority.cmp(&b.priority))
                .then_with(|| a.id.cmp(&b.id))
        });
        eligible
    }
}

fn compute_sticky_index(
    eligible: &[ProviderAccountConfig],
    state: Option<&StickyRrState>,
    limit: u32,
) -> (usize, u32) {
    let len = eligible.len();
    let Some(st) = state else {
        return (0, 1);
    };

    if let Some(current_id) = &st.current_account_id
        && let Some(cur_pos) = eligible.iter().position(|acc| &acc.id == current_id)
    {
        if st.consecutive_uses < limit {
            return (cur_pos, st.consecutive_uses.saturating_add(1));
        }
        // Limit reached: rotate to next healthy account.
        return ((cur_pos + 1) % len, 1);
    }

    // Previous account disappeared or cooled down -> rotate from cursor.
    let next_idx = st.cursor % len;
    (next_idx, 1)
}

fn order_weighted(mut remaining: Vec<ProviderAccountConfig>) -> Vec<ProviderAccountConfig> {
    let mut rng = rand::rng();
    let mut ordered = Vec::with_capacity(remaining.len());

    while !remaining.is_empty() {
        let total_weight: u64 = remaining.iter().map(|a| a.weight.max(1) as u64).sum();
        if total_weight == 0 {
            ordered.append(&mut remaining);
            break;
        }
        let mut pick = rng.random_range(0..total_weight);
        let mut chosen_idx = 0;
        for (idx, acc) in remaining.iter().enumerate() {
            let w = acc.weight.max(1) as u64;
            if pick < w {
                chosen_idx = idx;
                break;
            }
            pick -= w;
        }
        ordered.push(remaining.remove(chosen_idx));
    }

    ordered
}

fn check_limits(
    account: &ProviderAccountConfig,
    reqs_last_min: u64,
    tokens_last_min: u64,
    daily_spend: f64,
    estimated_tokens: u64,
) -> bool {
    if let Some(rpm) = account.quota_rpm
        && rpm > 0
        && reqs_last_min >= rpm as u64
    {
        return false;
    }
    if let Some(tpm) = account.quota_tpm
        && tpm > 0
        && (tokens_last_min >= tpm
            || (tokens_last_min > 0 && tokens_last_min.saturating_add(estimated_tokens) > tpm))
    {
        return false;
    }
    if let Some(budget) = account.daily_budget_usd
        && budget > 0.0
        && daily_spend >= budget
    {
        return false;
    }
    true
}

fn compute_headroom_fraction(
    account: &ProviderAccountConfig,
    reqs_last_min: u64,
    tokens_last_min: u64,
    daily_spend: f64,
) -> f64 {
    let mut headroom = 1.0_f64;

    if let Some(rpm) = account.quota_rpm
        && rpm > 0
    {
        let frac = ((rpm as f64 - reqs_last_min as f64) / rpm as f64).clamp(0.0, 1.0);
        headroom = headroom.min(frac);
    }
    if let Some(tpm) = account.quota_tpm
        && tpm > 0
    {
        let frac = ((tpm as f64 - tokens_last_min as f64) / tpm as f64).clamp(0.0, 1.0);
        headroom = headroom.min(frac);
    }
    if let Some(budget) = account.daily_budget_usd
        && budget > 0.0
    {
        let frac = ((budget - daily_spend) / budget).clamp(0.0, 1.0);
        headroom = headroom.min(frac);
    }

    headroom
}

fn is_unrefreshable_expired_oauth(account: &ProviderAccountConfig, now: DateTime<Utc>) -> bool {
    account.api_key.is_none()
        && account.oauth_access_token.is_some()
        && account.oauth_refresh_token.is_none()
        && account.oauth_expires_at.is_some_and(|exp| exp <= now)
}

pub(crate) fn account_supports_model(account: &ProviderAccountConfig, model: &str) -> bool {
    if account.models.is_empty() {
        return true;
    }
    let needle = model.trim().to_ascii_lowercase();
    let needle_leaf = needle.rsplit('/').next().unwrap_or(&needle);
    account.models.iter().any(|m| {
        let ml = m.trim().to_ascii_lowercase();
        let ml_leaf = ml.rsplit('/').next().unwrap_or(&ml);
        ml == "*" || ml == needle || ml_leaf == needle_leaf
    })
}
