//! All 22 OmniRoute + 9router Combo routing and load-balancing strategies (`ComboResolver`).
//!
//! Resolves a configured [`ComboConfig`] into an [`ExecutionMode`] and an ordered failover list
//! of [`ResolvedCandidate`]s while respecting 3-layer resilience, multi-account quotas,
//! pricing, EWMA latency, context window capacity, prompt-cache affinity, and OAuth expiry.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use rand::RngExt;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use ur_core::pricing::lookup_model_pricing;
use ur_core::{
    Capability, ComboConfig, ComboStrategy, ComboTarget, DEFAULT_LONG_CONTEXT_THRESHOLD,
    ProviderAccountConfig, ThinkingDirective, parse_model_spec_with_providers,
};
use ur_providers::ProviderRegistry;

use crate::accounts::{AccountSelectionPolicy, AccountSelector};
use crate::resilience::{
    ProviderCircuitState, ResilienceTracker, canonical_provider_key, providers_match,
};

/// A concrete resolved upstream target candidate ready for gateway execution or failover.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedCandidate {
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingDirective>,
    /// Computed strategy ranking score (higher = more preferred).
    pub score: f64,
    /// Explainable human-readable selection reason.
    pub reason: String,
}

/// Execution orchestration mode determined by routing / combo strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum ExecutionMode {
    /// Standard sequential execution with failover through `candidates`.
    Single,
    /// Parallel panel execution followed by a judge model synthesizing the final response.
    Fusion {
        panel: Vec<ResolvedCandidate>,
        judge: ResolvedCandidate,
    },
    /// Multi-stage sequential pipeline (e.g., draft -> refine -> review).
    Pipeline { stages: Vec<ResolvedCandidate> },
}

/// Request-scoped signals consumed by context-, cache-, capability-, and cost-aware combo strategies.
#[derive(Debug, Clone)]
pub struct ComboContext {
    pub estimated_tokens: u64,
    pub has_images: bool,
    pub has_tools: bool,
    pub has_thinking: bool,
    pub is_web_search: bool,
    pub session_id: Option<String>,
    pub prompt_prefix_hash: Option<u64>,
    pub context_relay_threshold: u64,
    pub requested_thinking: Option<ThinkingDirective>,
    /// When `true`, resolution performs zero mutations to round-robin or affinity counters.
    pub simulate: bool,
}

impl Default for ComboContext {
    fn default() -> Self {
        Self {
            estimated_tokens: 0,
            has_images: false,
            has_tools: false,
            has_thinking: false,
            is_web_search: false,
            session_id: None,
            prompt_prefix_hash: None,
            context_relay_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            requested_thinking: None,
            simulate: false,
        }
    }
}

/// Resolved output from [`ComboResolver::resolve`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComboResolution {
    pub execution_mode: ExecutionMode,
    pub candidates: Vec<ResolvedCandidate>,
    pub strategy: ComboStrategy,
}

#[derive(Debug, Clone, Default)]
struct ComboStickyRrState {
    current_key: Option<String>,
    consecutive_uses: u32,
    cursor: usize,
}

#[derive(Debug, Default)]
struct ComboResolverState {
    round_robin: HashMap<String, ComboStickyRrState>,
    lkgp_by_combo: HashMap<String, String>,
    session_affinity: HashMap<String, String>,
}

/// Internal enriched representation of an evaluated `ComboTarget`.
#[derive(Debug, Clone)]
struct CandidateEval {
    index: usize,
    provider_id: String,
    account_id: Option<String>,
    account: Option<ProviderAccountConfig>,
    model: String,
    thinking: Option<ThinkingDirective>,
    weight: u32,
    priority: i32,
    role: Option<String>,
    healthy: bool,
    target_key: String,
}

impl CandidateEval {
    fn into_candidate(self, score: f64, reason: String) -> ResolvedCandidate {
        ResolvedCandidate {
            provider_id: self.provider_id,
            account_id: self.account_id,
            model: self.model,
            thinking: self.thinking,
            score,
            reason,
        }
    }
}

/// Thread-safe resolver implementing ALL 22 [`ComboStrategy`] algorithms.
#[derive(Debug, Default)]
pub struct ComboResolver {
    state: RwLock<ComboResolverState>,
}

impl ComboResolver {
    /// Create a new `ComboResolver`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the last known good target for a specific combo (used by `ComboStrategy::Lkgp`).
    pub fn record_combo_success(
        &self,
        combo_id: &str,
        provider_id: &str,
        account_id: Option<&str>,
        model: &str,
    ) {
        let key = make_target_key(provider_id, account_id, model);
        let mut guard = self.state.write();
        guard.lkgp_by_combo.insert(combo_id.to_string(), key);
    }

    /// Clear all sticky round-robin, LKGP, and session-affinity caches.
    pub fn reset(&self) {
        let mut guard = self.state.write();
        guard.round_robin.clear();
        guard.lkgp_by_combo.clear();
        guard.session_affinity.clear();
    }

    /// Resolve a [`ComboConfig`] into an [`ExecutionMode`] and ranked [`ResolvedCandidate`] list.
    pub fn resolve(
        &self,
        combo: &ComboConfig,
        accounts: &[ProviderAccountConfig],
        resilience: &ResilienceTracker,
        account_selector: &AccountSelector,
        ctx: &ComboContext,
    ) -> ComboResolution {
        self.resolve_at(
            combo,
            accounts,
            resilience,
            account_selector,
            ctx,
            Utc::now(),
        )
    }

    /// Timestamp-injectable variant of [`Self::resolve`].
    pub fn resolve_at(
        &self,
        combo: &ComboConfig,
        accounts: &[ProviderAccountConfig],
        resilience: &ResilienceTracker,
        account_selector: &AccountSelector,
        ctx: &ComboContext,
        now: DateTime<Utc>,
    ) -> ComboResolution {
        if !combo.enabled || combo.targets.is_empty() {
            return ComboResolution {
                execution_mode: ExecutionMode::Single,
                candidates: Vec::new(),
                strategy: combo.strategy,
            };
        }

        let extra_providers: Vec<&str> = accounts.iter().map(|a| a.provider_id.as_str()).collect();

        let all_enabled: Vec<CandidateEval> = combo
            .targets
            .iter()
            .enumerate()
            .filter(|(_, t)| t.enabled)
            .filter_map(|(idx, target)| {
                expand_combo_target(
                    idx,
                    target,
                    accounts,
                    &extra_providers,
                    resilience,
                    account_selector,
                    ctx,
                    now,
                )
            })
            .collect();

        let healthy: Vec<CandidateEval> =
            all_enabled.iter().filter(|c| c.healthy).cloned().collect();

        // Exhaustive match over ALL 22 ComboStrategy variants.
        match combo.strategy {
            ComboStrategy::Priority => {
                let candidates = resolve_priority(healthy);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Fallback => {
                let candidates = resolve_fallback(healthy);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::RoundRobin => {
                let candidates =
                    self.resolve_round_robin(&combo.id, combo.sticky_limit, healthy, ctx.simulate);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Weighted => {
                let candidates = resolve_weighted(healthy);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::P2c => {
                let candidates = resolve_p2c(healthy, resilience, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Random => {
                let candidates = resolve_random(healthy, "uniform random healthy target");
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::LeastUsed => {
                let candidates = resolve_least_used(healthy, resilience, account_selector, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::CostOptimized => {
                let candidates = resolve_cost_optimized(healthy, resilience, ctx.estimated_tokens);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Latency => {
                let candidates = resolve_latency(healthy, resilience, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::ResetAware => {
                let candidates = resolve_reset_aware(healthy, resilience, account_selector, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::ResetWindow => {
                let candidates = resolve_reset_window(healthy, resilience, account_selector, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::ExpiryFirst => {
                let candidates = resolve_expiry_first(healthy, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Headroom => {
                let candidates = resolve_headroom(healthy, resilience, account_selector, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::QuotaWeighted => {
                let candidates = resolve_quota_weighted(healthy, resilience, account_selector, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::StrictRandom => {
                let candidates = resolve_random(all_enabled, "strict-random (stateless)");
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Auto => {
                let candidates = self.resolve_auto(healthy, resilience, account_selector, ctx, now);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Lkgp => {
                let candidates = self.resolve_lkgp(&combo.id, healthy, resilience);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::ContextOptimized => {
                let candidates = resolve_context_optimized(healthy, ctx.estimated_tokens);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::CacheOptimized => {
                let candidates = resolve_cache_optimized(healthy, ctx);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::ContextRelay => {
                let candidates = resolve_context_relay(healthy, ctx);
                ComboResolution {
                    execution_mode: ExecutionMode::Single,
                    candidates,
                    strategy: combo.strategy,
                }
            }
            ComboStrategy::Fusion => resolve_fusion(
                combo,
                healthy,
                accounts,
                &extra_providers,
                resilience,
                account_selector,
                ctx,
                now,
            ),
            ComboStrategy::Pipeline => resolve_pipeline(healthy),
        }
    }

    fn resolve_round_robin(
        &self,
        combo_id: &str,
        sticky_limit: u32,
        mut healthy: Vec<CandidateEval>,
        simulate: bool,
    ) -> Vec<ResolvedCandidate> {
        if healthy.is_empty() {
            return Vec::new();
        }
        healthy.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.index.cmp(&b.index))
        });
        let limit = sticky_limit.max(1);
        let len = healthy.len();

        let (chosen_idx, use_num) = if simulate {
            let guard = self.state.read();
            let st = guard.round_robin.get(combo_id);
            compute_combo_sticky_index(&healthy, st, limit)
        } else {
            let mut guard = self.state.write();
            let st = guard.round_robin.entry(combo_id.to_string()).or_default();
            let (idx, uses) = compute_combo_sticky_index(&healthy, Some(st), limit);
            st.current_key = Some(healthy[idx].target_key.clone());
            st.consecutive_uses = uses;
            st.cursor = idx;
            (idx, uses)
        };

        let mut out = Vec::with_capacity(len);
        for offset in 0..len {
            let item = healthy[(chosen_idx + offset) % len].clone();
            let score = (len - offset) as f64 * 100.0;
            let reason = if offset == 0 {
                format!("sticky round-robin (use {use_num}/{limit})")
            } else {
                format!("round-robin failover #{offset}")
            };
            out.push(item.into_candidate(score, reason));
        }
        out
    }

    fn resolve_lkgp(
        &self,
        combo_id: &str,
        mut healthy: Vec<CandidateEval>,
        resilience: &ResilienceTracker,
    ) -> Vec<ResolvedCandidate> {
        if healthy.is_empty() {
            return Vec::new();
        }

        let explicit_key = self.state.read().lkgp_by_combo.get(combo_id).cloned();

        // Find either explicitly recorded combo LKGP or the healthy candidate with the most recent
        // clean success in `ResilienceTracker`.
        let best_idx = explicit_key
            .as_deref()
            .and_then(|key| healthy.iter().position(|c| c.target_key == key))
            .or_else(|| {
                healthy
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        let ts = resilience.last_success_for_target(
                            &c.provider_id,
                            c.account_id.as_deref(),
                            &c.model,
                        )?;
                        // Ensure no subsequent failure invalidated this success.
                        if let Some(aid) = c.account_id.as_deref() {
                            let win = resilience.account_usage_window(aid);
                            if win.last_failure_at.is_some_and(|f| f > ts) {
                                return None;
                            }
                        }
                        Some((i, ts))
                    })
                    .max_by_key(|&(_, ts)| ts)
                    .map(|(i, _)| i)
            });

        let mut out = Vec::with_capacity(healthy.len());
        if let Some(idx) = best_idx {
            let lkgp = healthy.remove(idx);
            out.push(lkgp.into_candidate(1000.0, "last-known-good target".into()));
        }

        healthy.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.index.cmp(&b.index))
        });
        for item in healthy {
            let p = item.priority;
            let score = 500.0 - p as f64;
            out.push(item.into_candidate(score, format!("lkgp fallback (priority={p})")));
        }
        out
    }

    fn resolve_auto(
        &self,
        healthy: Vec<CandidateEval>,
        resilience: &ResilienceTracker,
        account_selector: &AccountSelector,
        ctx: &ComboContext,
        now: DateTime<Utc>,
    ) -> Vec<ResolvedCandidate> {
        if healthy.is_empty() {
            return Vec::new();
        }

        let session_key = ctx
            .session_id
            .clone()
            .or_else(|| ctx.prompt_prefix_hash.map(|h| format!("pfx:{h:016x}")));

        let cached_target_key = session_key
            .as_deref()
            .and_then(|sk| self.state.read().session_affinity.get(sk).cloned());

        let mut scored: Vec<(f64, String, CandidateEval)> = healthy
            .into_iter()
            .map(|c| {
                // 1. Health (0..25 pts)
                let circuit = resilience.provider_circuit_info_at(&c.provider_id, now);
                let health_base = match circuit.state {
                    ProviderCircuitState::Closed => 1.0,
                    ProviderCircuitState::HalfOpen => 0.6,
                    ProviderCircuitState::Degraded => 0.35,
                    ProviderCircuitState::Open => 0.0,
                };
                let health_pts = (health_base * (1.0 - circuit.rolling_error_rate * 0.5)) * 25.0;

                // 2. EWMA Latency (0..20 pts)
                let latency_ms = effective_latency_ms(&c, resilience);
                let latency_pts = (1.0 / (1.0 + latency_ms / 500.0)) * 20.0;

                // 3. Cost Efficiency (0..15 pts)
                let blended_cost = blended_cost_per_million(&c.provider_id, &c.model);
                let cost_pts = (1.0 / (1.0 + blended_cost / 3.0)) * 15.0;

                // 4. Context Capacity (0..15 pts, heavy overflow penalty if prompt exceeds window)
                let window = estimate_model_context_window(&c.model);
                let context_pts = if ctx.estimated_tokens == 0 {
                    10.0 + ((window as f64).log10().clamp(4.0, 6.5) - 4.0) * 2.0
                } else if ctx.estimated_tokens > window {
                    -40.0
                } else {
                    let ratio = ctx.estimated_tokens as f64 / window as f64;
                    if ratio > 0.85 {
                        3.0
                    } else {
                        (1.0 - ratio * 0.5) * 15.0
                    }
                };

                // 5. Cache Affinity (0..10 pts)
                let mut cache_pts = 0.0;
                if cached_target_key.as_deref() == Some(c.target_key.as_str()) {
                    cache_pts += 7.0;
                }
                if provider_has_capability(&c.provider_id, Capability::PromptCaching) {
                    cache_pts += 3.0;
                }

                // 6. Quota Headroom (0..10 pts)
                let headroom = c
                    .account
                    .as_ref()
                    .map(|acc| {
                        account_selector
                            .quota_snapshot_at(acc, resilience, ctx.estimated_tokens, now)
                            .headroom_fraction
                    })
                    .unwrap_or(1.0);
                let headroom_pts = headroom * 10.0;

                // 7. Capability Fit (0..5 pts, with penalty if required capability missing)
                let cap_pts = compute_capability_fit_score(&c.provider_id, &c.model, ctx);

                let total = (health_pts
                    + latency_pts
                    + cost_pts
                    + context_pts
                    + cache_pts
                    + headroom_pts
                    + cap_pts)
                    .max(0.0);

                let reason = format!(
                    "auto score={total:.1} (health={health_pts:.1}, lat={latency_pts:.1}, cost={cost_pts:.1}, ctx={context_pts:.1}, cache={cache_pts:.1}, quota={headroom_pts:.1}, cap={cap_pts:.1})"
                );
                (total, reason, c)
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.2.priority.cmp(&b.2.priority))
                .then_with(|| a.2.index.cmp(&b.2.index))
        });

        if !ctx.simulate
            && let (Some(sk), Some((_, _, winner))) = (session_key, scored.first())
        {
            let mut guard = self.state.write();
            if guard.session_affinity.len() > 10_000 {
                guard.session_affinity.clear();
            }
            guard.session_affinity.insert(sk, winner.target_key.clone());
        }

        scored
            .into_iter()
            .map(|(score, reason, c)| c.into_candidate(score, reason))
            .collect()
    }
}

// ── Individual Strategy Implementations ────────────────────────────────────────

fn resolve_priority(mut healthy: Vec<CandidateEval>) -> Vec<ResolvedCandidate> {
    healthy.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.index.cmp(&b.index))
    });
    healthy
        .into_iter()
        .map(|c| {
            let p = c.priority;
            c.into_candidate(1000.0 - p as f64, format!("priority order (priority={p})"))
        })
        .collect()
}

fn resolve_fallback(mut healthy: Vec<CandidateEval>) -> Vec<ResolvedCandidate> {
    healthy.sort_by_key(|c| c.index);
    healthy
        .into_iter()
        .enumerate()
        .map(|(pos, c)| {
            let reason = if pos == 0 {
                "primary fallback target".to_string()
            } else {
                format!("fallback target #{pos}")
            };
            c.into_candidate(1000.0 - pos as f64, reason)
        })
        .collect()
}

fn resolve_weighted(mut remaining: Vec<CandidateEval>) -> Vec<ResolvedCandidate> {
    if remaining.is_empty() {
        return Vec::new();
    }
    let total_initial: u64 = remaining.iter().map(|c| c.weight.max(1) as u64).sum();
    let mut rng = rand::rng();
    let mut out = Vec::with_capacity(remaining.len());

    while !remaining.is_empty() {
        let sum_w: u64 = remaining.iter().map(|c| c.weight.max(1) as u64).sum();
        let mut pick = rng.random_range(0..sum_w.max(1));
        let mut chosen_idx = 0usize;
        for (i, c) in remaining.iter().enumerate() {
            let w = c.weight.max(1) as u64;
            if pick < w {
                chosen_idx = i;
                break;
            }
            pick -= w;
        }
        let item = remaining.remove(chosen_idx);
        let w = item.weight.max(1);
        let score = w as f64 / total_initial.max(1) as f64 * 100.0;
        out.push(item.into_candidate(
            score,
            format!("weighted selection (weight={w}/{total_initial})"),
        ));
    }
    out
}

fn resolve_p2c(
    mut healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    if healthy.is_empty() {
        return Vec::new();
    }
    if healthy.len() == 1 {
        let only = healthy.remove(0);
        let load = effective_p2c_load(&only, resilience, now);
        return vec![only.into_candidate(
            10_000.0 / (1.0 + load),
            format!("p2c sole healthy target (load={load:.1})"),
        )];
    }

    let mut rng = rand::rng();
    let i = rng.random_range(0..healthy.len());
    let mut j = rng.random_range(0..healthy.len() - 1);
    if j >= i {
        j += 1;
    }

    let load_i = effective_p2c_load(&healthy[i], resilience, now);
    let load_j = effective_p2c_load(&healthy[j], resilience, now);

    let (win_idx, lose_idx, win_load, lose_load) = if load_i <= load_j {
        (i, j, load_i, load_j)
    } else {
        (j, i, load_j, load_i)
    };

    let (high_idx, low_idx) = if win_idx > lose_idx {
        (win_idx, lose_idx)
    } else {
        (lose_idx, win_idx)
    };
    let item_high = healthy.remove(high_idx);
    let item_low = healthy.remove(low_idx);
    let (winner, loser) = if win_idx > lose_idx {
        (item_high, item_low)
    } else {
        (item_low, item_high)
    };

    let mut out = Vec::with_capacity(healthy.len() + 2);
    out.push(winner.into_candidate(
        10_000.0 / (1.0 + win_load),
        format!("p2c winner (load={win_load:.1} vs {lose_load:.1})"),
    ));
    out.push(loser.into_candidate(
        10_000.0 / (1.0 + lose_load),
        format!("p2c runner-up (load={lose_load:.1})"),
    ));

    // Order remaining backups by ascending load.
    let mut rest: Vec<(f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| (effective_p2c_load(&c, resilience, now), c))
        .collect();
    rest.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (load, c) in rest {
        out.push(c.into_candidate(
            10_000.0 / (1.0 + load),
            format!("p2c backup (load={load:.1})"),
        ));
    }
    out
}

fn resolve_random(mut pool: Vec<CandidateEval>, label: &str) -> Vec<ResolvedCandidate> {
    if pool.is_empty() {
        return Vec::new();
    }
    let mut rng = rand::rng();
    pool.shuffle(&mut rng);
    let len = pool.len();
    pool.into_iter()
        .enumerate()
        .map(|(pos, c)| {
            let score = (len - pos) as f64 / len as f64 * 100.0;
            c.into_candidate(score, label.to_string())
        })
        .collect()
}

fn resolve_least_used(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(u64, u64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let (rpm, total) = if let Some(acc) = &c.account {
                let snap = account_selector.quota_snapshot_at(acc, resilience, 0, now);
                (snap.requests_last_minute, snap.total_requests)
            } else if let Some(aid) = &c.account_id {
                let win = resilience.account_usage_window_at(aid, now);
                (win.requests_last_minute, win.total_requests)
            } else {
                (0, 0)
            };
            (rpm, total, c)
        })
        .collect();

    items.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.priority.cmp(&b.2.priority))
            .then_with(|| a.2.index.cmp(&b.2.index))
    });

    items
        .into_iter()
        .map(|(rpm, total, c)| {
            let score = 1000.0 / (1.0 + rpm as f64 + (total as f64 * 0.01));
            c.into_candidate(score, format!("least-used ({rpm} req/min, {total} total)"))
        })
        .collect()
}

fn resolve_cost_optimized(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    estimated_tokens: u64,
) -> Vec<ResolvedCandidate> {
    let input_toks = estimated_tokens.max(1_000) as f64;
    let output_toks = (input_toks * 0.25).clamp(256.0, 4_096.0);

    let mut items: Vec<(f64, f64, f64, f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let full_spec = format!("{},{}", c.provider_id, c.model);
            let pricing = lookup_model_pricing(&full_spec);
            let est_req_cost = (input_toks * pricing.input_per_million
                + output_toks * pricing.output_per_million)
                / 1_000_000.0;
            let lat = effective_latency_ms(&c, resilience);
            (
                est_req_cost,
                pricing.input_per_million,
                pricing.output_per_million,
                lat,
                c,
            )
        })
        .collect();

    items.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.4.priority.cmp(&b.4.priority))
            .then_with(|| a.3.total_cmp(&b.3))
            .then_with(|| a.4.index.cmp(&b.4.index))
    });

    items
        .into_iter()
        .map(|(est_cost, in_m, out_m, _, c)| {
            let score = 100.0 / (0.001 + est_cost * 100.0);
            c.into_candidate(
                score,
                format!("cost-optimized (${in_m:.2}/${out_m:.2} per 1M)"),
            )
        })
        .collect()
}

fn resolve_latency(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let mut lat = effective_latency_ms(&c, resilience);
            if resilience.provider_circuit_state_at(&c.provider_id, now)
                == ProviderCircuitState::Degraded
            {
                lat += 400.0;
            }
            (lat, c)
        })
        .collect();

    items.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.priority.cmp(&b.1.priority))
            .then_with(|| a.1.index.cmp(&b.1.index))
    });

    items
        .into_iter()
        .map(|(lat, c)| {
            let score = 10_000.0 / (1.0 + lat);
            c.into_candidate(score, format!("lowest latency ({lat:.0}ms ewma)"))
        })
        .collect()
}

fn resolve_reset_aware(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(f64, u64, f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let (reset_secs, headroom) = if let Some(acc) = &c.account {
                let snap = account_selector.quota_snapshot_at(acc, resilience, 0, now);
                (snap.reset_in_secs, snap.headroom_fraction)
            } else {
                (0, 1.0)
            };
            let freshness = 1.0 - (reset_secs as f64 / 60.0).clamp(0.0, 1.0);
            let score = freshness * 70.0 + headroom * 30.0;
            (score, reset_secs, headroom, c)
        })
        .collect();

    items.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.3.priority.cmp(&b.3.priority))
            .then_with(|| a.3.index.cmp(&b.3.index))
    });

    items
        .into_iter()
        .map(|(score, reset_secs, headroom, c)| {
            c.into_candidate(
                score,
                format!(
                    "reset-aware (resets in {reset_secs}s, headroom={:.0}%)",
                    headroom * 100.0
                ),
            )
        })
        .collect()
}

fn resolve_reset_window(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(f64, u64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let (util, rpm) = if let Some(acc) = &c.account {
                let snap = account_selector.quota_snapshot_at(acc, resilience, 0, now);
                (snap.window_utilization, snap.requests_last_minute)
            } else {
                (0.0, 0)
            };
            (util, rpm, c)
        })
        .collect();

    items.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.priority.cmp(&b.2.priority))
            .then_with(|| a.2.index.cmp(&b.2.index))
    });

    items
        .into_iter()
        .map(|(util, _, c)| {
            let score = (1.0 - util) * 100.0;
            c.into_candidate(
                score,
                format!("reset-window balance ({:.0}% used)", util * 100.0),
            )
        })
        .collect()
}

fn resolve_expiry_first(healthy: Vec<CandidateEval>, now: DateTime<Utc>) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(Option<i64>, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let secs_to_expiry = c
                .account
                .as_ref()
                .and_then(|acc| acc.oauth_expires_at)
                .map(|exp| exp.signed_duration_since(now).num_seconds().max(0));
            (secs_to_expiry, c)
        })
        .collect();

    // Expiring grants come BEFORE non-expiring credentials, ordered soonest expiry first!
    items.sort_by(|a, b| match (a.0, b.0) {
        (Some(sa), Some(sb)) => sa
            .cmp(&sb)
            .then_with(|| a.1.priority.cmp(&b.1.priority))
            .then_with(|| a.1.index.cmp(&b.1.index)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => {
            a.1.priority
                .cmp(&b.1.priority)
                .then_with(|| a.1.index.cmp(&b.1.index))
        }
    });

    items
        .into_iter()
        .map(|(secs, c)| match secs {
            Some(s) => {
                let score = 1000.0 / (1.0 + (s as f64 / 3600.0));
                c.into_candidate(score, format!("expiry-first (expires in {}m)", s / 60))
            }
            None => {
                let p = c.priority;
                c.into_candidate(10.0 - p as f64 * 0.01, "expiry-first (non-expiring)".into())
            }
        })
        .collect()
}

fn resolve_headroom(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let headroom = c
                .account
                .as_ref()
                .map(|acc| {
                    account_selector
                        .quota_snapshot_at(acc, resilience, 0, now)
                        .headroom_fraction
                })
                .unwrap_or(1.0);
            (headroom, c)
        })
        .collect();

    items.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.priority.cmp(&b.1.priority))
            .then_with(|| a.1.index.cmp(&b.1.index))
    });

    items
        .into_iter()
        .map(|(headroom, c)| {
            c.into_candidate(
                headroom * 100.0,
                format!("max quota headroom ({:.1}%)", headroom * 100.0),
            )
        })
        .collect()
}

fn resolve_quota_weighted(
    healthy: Vec<CandidateEval>,
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    now: DateTime<Utc>,
) -> Vec<ResolvedCandidate> {
    if healthy.is_empty() {
        return Vec::new();
    }

    let mut remaining: Vec<(f64, f64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let headroom = c
                .account
                .as_ref()
                .map(|acc| {
                    account_selector
                        .quota_snapshot_at(acc, resilience, 0, now)
                        .headroom_fraction
                })
                .unwrap_or(1.0);
            let eff_weight = (headroom.max(0.01)) * (c.weight.max(1) as f64);
            (eff_weight, headroom, c)
        })
        .collect();

    let mut rng = rand::rng();
    let mut out = Vec::with_capacity(remaining.len());

    while !remaining.is_empty() {
        let total: f64 = remaining.iter().map(|(w, _, _)| *w).sum();
        let mut pick = rng.random::<f64>() * total.max(1e-9);
        let mut chosen_idx = 0usize;
        for (i, (w, _, _)) in remaining.iter().enumerate() {
            if pick <= *w {
                chosen_idx = i;
                break;
            }
            pick -= *w;
        }
        let (eff_w, headroom, item) = remaining.remove(chosen_idx);
        let raw_w = item.weight.max(1);
        out.push(item.into_candidate(
            eff_w * 100.0,
            format!(
                "quota-weighted (headroom={:.1}%, weight={raw_w})",
                headroom * 100.0
            ),
        ));
    }
    out
}

fn resolve_context_optimized(
    healthy: Vec<CandidateEval>,
    estimated_tokens: u64,
) -> Vec<ResolvedCandidate> {
    let mut items: Vec<(f64, u64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let window = estimate_model_context_window(&c.model);
            let fits_comfortably = window as f64 >= (estimated_tokens as f64 * 1.2);
            let score = if estimated_tokens >= 32_000 {
                // High-context request: strongly reward largest window that fits comfortably.
                let fit_bonus = if fits_comfortably {
                    500.0
                } else if window >= estimated_tokens {
                    200.0
                } else {
                    0.0
                };
                fit_bonus + (window as f64 / 10_000.0)
            } else {
                // Standard request: still prefer higher context window with gentle priority tie-break.
                let fit_bonus = if window >= estimated_tokens {
                    200.0
                } else {
                    0.0
                };
                fit_bonus + (window as f64 / 100_000.0) - (c.priority as f64 * 0.01)
            };
            (score, window, c)
        })
        .collect();

    items.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.2.priority.cmp(&b.2.priority))
            .then_with(|| a.2.index.cmp(&b.2.index))
    });

    items
        .into_iter()
        .map(|(score, window, c)| {
            c.into_candidate(
                score,
                format!("context-optimized (window={window}, tokens={estimated_tokens})"),
            )
        })
        .collect()
}

fn resolve_cache_optimized(
    healthy: Vec<CandidateEval>,
    ctx: &ComboContext,
) -> Vec<ResolvedCandidate> {
    if healthy.is_empty() {
        return Vec::new();
    }

    let affinity_seed: u64 = if let Some(sid) = &ctx.session_id
        && !sid.is_empty()
    {
        fnv1a_64(sid.as_bytes())
    } else {
        ctx.prompt_prefix_hash.unwrap_or_default()
    };

    // Rendezvous (Highest Random Weight) hashing keeps each session/prefix pinned to the same
    // warm prompt-cache target even when sibling targets join or leave the healthy pool.
    let mut ranked: Vec<(u64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let mut key_buf = Vec::with_capacity(8 + c.target_key.len());
            key_buf.extend_from_slice(&affinity_seed.to_le_bytes());
            key_buf.extend_from_slice(c.target_key.as_bytes());
            let mut weight_hash = fnv1a_64(&key_buf);
            if affinity_seed == 0
                && provider_has_capability(&c.provider_id, Capability::PromptCaching)
            {
                // When no session/prefix key is provided, gently favor prompt-caching providers.
                weight_hash = weight_hash.saturating_add(1u64 << 60);
            }
            (weight_hash, c)
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.priority.cmp(&b.1.priority))
            .then_with(|| a.1.index.cmp(&b.1.index))
    });

    let len = ranked.len();
    ranked
        .into_iter()
        .enumerate()
        .map(|(pos, (_, c))| {
            let score = (len - pos) as f64 * 100.0;
            c.into_candidate(
                score,
                format!(
                    "cache-optimized affinity (key={:08x})",
                    affinity_seed & 0xFFFF_FFFF
                ),
            )
        })
        .collect()
}

fn resolve_context_relay(
    healthy: Vec<CandidateEval>,
    ctx: &ComboContext,
) -> Vec<ResolvedCandidate> {
    if healthy.is_empty() {
        return Vec::new();
    }
    let threshold = ctx.context_relay_threshold.max(1);
    let overflow = ctx.estimated_tokens >= threshold;

    let mut items: Vec<(bool, u64, CandidateEval)> = healthy
        .into_iter()
        .map(|c| {
            let is_relay_role = c.role.as_deref().is_some_and(|r| {
                let rl = r.to_ascii_lowercase();
                rl == "relay" || rl == "overflow" || rl == "long-context" || rl == "long_context"
            });
            let window = estimate_model_context_window(&c.model);
            (is_relay_role, window, c)
        })
        .collect();

    if overflow {
        // Relay overflow requests to explicit relay/overflow targets first, then largest context window.
        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.priority.cmp(&b.2.priority))
                .then_with(|| a.2.index.cmp(&b.2.index))
        });
        items
            .into_iter()
            .enumerate()
            .map(|(pos, (_, window, c))| {
                let score = 1000.0 - pos as f64 * 10.0;
                c.into_candidate(
                    score,
                    format!(
                        "context-relay overflow ({} >= {threshold}, window={window})",
                        ctx.estimated_tokens
                    ),
                )
            })
            .collect()
    } else {
        // Below threshold: keep non-relay primary targets first in priority order.
        items.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.2.priority.cmp(&b.2.priority))
                .then_with(|| a.2.index.cmp(&b.2.index))
        });
        items
            .into_iter()
            .enumerate()
            .map(|(pos, (_, window, c))| {
                let score = 1000.0 - pos as f64 * 10.0;
                c.into_candidate(
                    score,
                    format!(
                        "context-relay primary ({} < {threshold}, window={window})",
                        ctx.estimated_tokens
                    ),
                )
            })
            .collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_fusion(
    combo: &ComboConfig,
    mut healthy: Vec<CandidateEval>,
    accounts: &[ProviderAccountConfig],
    extra_providers: &[&str],
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    ctx: &ComboContext,
    now: DateTime<Utc>,
) -> ComboResolution {
    if healthy.is_empty() {
        return ComboResolution {
            execution_mode: ExecutionMode::Single,
            candidates: Vec::new(),
            strategy: ComboStrategy::Fusion,
        };
    }

    healthy.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.index.cmp(&b.index))
    });

    let mut explicit_judges = Vec::new();
    let mut panel_evals = Vec::new();
    for item in healthy {
        if item
            .role
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("judge"))
        {
            explicit_judges.push(item);
        } else {
            panel_evals.push(item);
        }
    }

    // Resolve configured judge_model if present.
    let configured_judge = combo.judge_model.as_deref().and_then(|jm| {
        let trimmed = jm.trim();
        if trimmed.is_empty() {
            return None;
        }
        let synth = ComboTarget {
            target: trimmed.to_string(),
            account_id: None,
            model: None,
            weight: 1,
            priority: 0,
            enabled: true,
            role: Some("judge".to_string()),
        };
        expand_combo_target(
            usize::MAX,
            &synth,
            accounts,
            extra_providers,
            resilience,
            account_selector,
            ctx,
            now,
        )
        .filter(|e| e.healthy)
        .map(|e| e.into_candidate(1000.0, "fusion judge model".to_string()))
    });

    // If all targets were marked "judge", treat them as panel as well.
    if panel_evals.is_empty() {
        panel_evals = explicit_judges.clone();
    }

    let panel: Vec<ResolvedCandidate> = panel_evals
        .iter()
        .enumerate()
        .map(|(i, c)| {
            c.clone()
                .into_candidate(500.0 - i as f64, format!("fusion panel member #{}", i + 1))
        })
        .collect();

    let judge = configured_judge
        .or_else(|| {
            explicit_judges
                .into_iter()
                .next()
                .map(|j| j.into_candidate(1000.0, "fusion designated judge".to_string()))
        })
        .unwrap_or_else(|| {
            let mut j = panel[0].clone();
            j.score = 1000.0;
            j.reason = "fusion default judge (primary panel member)".to_string();
            j
        });

    let mut candidates = panel.clone();
    if !candidates.iter().any(|c| {
        c.provider_id == judge.provider_id
            && c.account_id == judge.account_id
            && c.model == judge.model
    }) {
        candidates.push(judge.clone());
    }

    ComboResolution {
        execution_mode: ExecutionMode::Fusion { panel, judge },
        candidates,
        strategy: ComboStrategy::Fusion,
    }
}

fn resolve_pipeline(mut healthy: Vec<CandidateEval>) -> ComboResolution {
    if healthy.is_empty() {
        return ComboResolution {
            execution_mode: ExecutionMode::Single,
            candidates: Vec::new(),
            strategy: ComboStrategy::Pipeline,
        };
    }

    healthy.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.index.cmp(&b.index))
    });
    let total = healthy.len();
    let stages: Vec<ResolvedCandidate> = healthy
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let role_label = c.role.clone().unwrap_or_else(|| match i {
                0 => "draft".to_string(),
                n if n + 1 == total => "refine".to_string(),
                _ => format!("stage-{}", i + 1),
            });
            let score = (total - i) as f64 * 100.0;
            c.into_candidate(
                score,
                format!("pipeline stage {}/{total} ({role_label})", i + 1),
            )
        })
        .collect();

    ComboResolution {
        execution_mode: ExecutionMode::Pipeline {
            stages: stages.clone(),
        },
        candidates: stages,
        strategy: ComboStrategy::Pipeline,
    }
}

// ── Target Expansion & Scoring Helpers ─────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn expand_combo_target(
    index: usize,
    target: &ComboTarget,
    accounts: &[ProviderAccountConfig],
    extra_providers: &[&str],
    resilience: &ResilienceTracker,
    account_selector: &AccountSelector,
    ctx: &ComboContext,
    now: DateTime<Utc>,
) -> Option<CandidateEval> {
    let parsed = parse_model_spec_with_providers(&target.target, extra_providers);

    let (provider_id, model) = match (parsed.provider, &target.model) {
        (Some(p), Some(m)) => (p, m.clone()),
        (Some(p), None) => (p, parsed.model),
        (None, Some(m)) => {
            // `target.target` may be a provider ID when `target.model` is set separately.
            (parsed.model, m.clone())
        }
        (None, None) => {
            // Try account_id lookup, then catalog match against configured accounts.
            let inferred_provider = target
                .account_id
                .as_deref()
                .and_then(|aid| accounts.iter().find(|a| a.id == aid))
                .map(|a| a.provider_id.clone())
                .or_else(|| infer_provider_for_model(&parsed.model, accounts))?;
            (inferred_provider, parsed.model)
        }
    };

    let thinking = parsed.thinking.or_else(|| ctx.requested_thinking.clone());

    // Resolve account & health status.
    let (account_id, account, healthy) = if let Some(pinned_id) = &target.account_id {
        if let Some(acc) = accounts.iter().find(|a| &a.id == pinned_id) {
            let ok = acc.enabled
                && resilience.is_available_at(&provider_id, &acc.id, &model, now)
                && account_selector
                    .quota_snapshot_at(acc, resilience, ctx.estimated_tokens, now)
                    .within_quota;
            (Some(acc.id.clone()), Some(acc.clone()), ok)
        } else {
            let ok = resilience.is_available_at(&provider_id, pinned_id, &model, now);
            (Some(pinned_id.clone()), None, ok)
        }
    } else {
        let provider_accounts_exist = accounts
            .iter()
            .any(|a| providers_match(&a.provider_id, &provider_id));
        if provider_accounts_exist {
            if let Some(acc) = account_selector
                .select_accounts_at(
                    &provider_id,
                    &model,
                    accounts,
                    resilience,
                    AccountSelectionPolicy::FillFirst,
                    ctx.estimated_tokens,
                    ctx.simulate,
                    now,
                )
                .into_iter()
                .next()
            {
                (Some(acc.id.clone()), Some(acc), true)
            } else {
                // Accounts exist for this provider, and ALL are disabled/unhealthy/over-quota.
                let fallback_acc = accounts
                    .iter()
                    .find(|a| providers_match(&a.provider_id, &provider_id))
                    .cloned();
                (
                    fallback_acc.as_ref().map(|a| a.id.clone()),
                    fallback_acc,
                    false,
                )
            }
        } else {
            // No accounts configured for this provider (e.g., keyless/local or dry config):
            // check provider-level circuit breaker & empty-account lockout.
            let ok = resilience.is_available_at(&provider_id, "", &model, now);
            (None, None, ok)
        }
    };

    let target_key = make_target_key(&provider_id, account_id.as_deref(), &model);

    Some(CandidateEval {
        index,
        provider_id,
        account_id,
        account,
        model,
        thinking,
        weight: target.weight,
        priority: target.priority,
        role: target.role.clone(),
        healthy,
        target_key,
    })
}

fn compute_combo_sticky_index(
    healthy: &[CandidateEval],
    state: Option<&ComboStickyRrState>,
    limit: u32,
) -> (usize, u32) {
    let len = healthy.len();
    let Some(st) = state else {
        return (0, 1);
    };

    if let Some(cur_key) = &st.current_key
        && let Some(pos) = healthy.iter().position(|c| &c.target_key == cur_key)
    {
        if st.consecutive_uses < limit {
            return (pos, st.consecutive_uses.saturating_add(1));
        }
        return ((pos + 1) % len, 1);
    }

    (st.cursor % len, 1)
}

fn effective_latency_ms(c: &CandidateEval, resilience: &ResilienceTracker) -> f64 {
    c.account_id
        .as_deref()
        .and_then(|aid| resilience.account_latency_ewma_ms(aid))
        .or_else(|| resilience.provider_latency_ewma_ms(&c.provider_id))
        .unwrap_or(500.0)
}

fn effective_p2c_load(
    c: &CandidateEval,
    resilience: &ResilienceTracker,
    now: DateTime<Utc>,
) -> f64 {
    let mut load = effective_latency_ms(c, resilience);
    if let Some(aid) = &c.account_id {
        let win = resilience.account_usage_window_at(aid, now);
        load += win.active_inflight as f64 * 250.0;
        load += win.requests_last_minute as f64 * 2.0;
    }
    if resilience.provider_circuit_state_at(&c.provider_id, now) == ProviderCircuitState::Degraded {
        load += 400.0;
    }
    load
}

fn blended_cost_per_million(provider_id: &str, model: &str) -> f64 {
    let full = format!("{provider_id},{model}");
    let p = lookup_model_pricing(&full);
    0.70 * p.input_per_million + 0.30 * p.output_per_million
}

fn provider_has_capability(provider_id: &str, cap: Capability) -> bool {
    ProviderRegistry::global()
        .get(provider_id)
        .is_some_and(|spec| spec.has_capability(cap))
}

fn compute_capability_fit_score(provider_id: &str, model: &str, ctx: &ComboContext) -> f64 {
    let m = model.to_ascii_lowercase();
    let spec = ProviderRegistry::global().get(provider_id);
    let mut score = 5.0;

    if ctx.has_images {
        let known_text_only = (m.contains("deepseek") && !m.contains("vl"))
            || m.contains("o1-mini")
            || m.contains("o3-mini")
            || m.contains("codestral")
            || m.contains("qwen-2.5-coder")
            || m.contains("qwen2.5-coder")
            || m.contains("qwen3-coder");
        let vision_ok = !known_text_only
            && (spec.is_some_and(|s| s.has_capability(Capability::Vision))
                || m.contains("claude")
                || m.contains("gpt-4o")
                || m.contains("gpt-4.1")
                || m.contains("gpt-5")
                || m.contains("gemini")
                || m.contains("pixtral")
                || m.contains("vl")
                || m.contains("vision"));
        if !vision_ok {
            score -= 15.0;
        }
    }
    if ctx.has_tools {
        let tools_ok = spec.is_some_and(|s| s.has_capability(Capability::Tools))
            || m.contains("claude")
            || m.contains("gpt")
            || m.contains("gemini")
            || m.contains("deepseek")
            || m.contains("qwen")
            || m.contains("mistral")
            || m.contains("grok");
        if !tools_ok {
            score -= 10.0;
        }
    }
    if ctx.has_thinking {
        let reasoning_ok = spec.is_some_and(|s| s.has_capability(Capability::Reasoning))
            || m.contains("opus")
            || m.contains("sonnet-4")
            || m.contains("3-7-sonnet")
            || m.contains("3.7-sonnet")
            || m.contains("o1")
            || m.contains("o3")
            || m.contains("o4")
            || m.contains("gpt-5")
            || m.contains("deepseek-r1")
            || m.contains("reasoner")
            || m.contains("gemini-2.5")
            || m.contains("gemini-3")
            || m.contains("qwq")
            || m.contains("thinking");
        if reasoning_ok {
            score += 3.0;
        } else {
            score -= 8.0;
        }
    }
    if ctx.is_web_search {
        let search_ok = spec.is_some_and(|s| s.has_capability(Capability::WebSearch))
            || m.contains("perplexity")
            || m.contains("sonar")
            || m.contains("gemini");
        if search_ok {
            score += 3.0;
        }
    }
    score
}

/// Estimate the maximum context window (in tokens) for a model ID.
pub fn estimate_model_context_window(model: &str) -> u64 {
    let lower = model.trim().to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(&lower);
    let clean = bare.split(':').next().unwrap_or(bare);

    if clean.contains("llama-4-scout") {
        10_000_000
    } else if clean.contains("gemini-2.5-pro")
        || clean.contains("gemini-1.5-pro")
        || clean.contains("gemini-3-pro")
    {
        2_000_000
    } else if clean.contains("gemini-2.5")
        || clean.contains("gemini-2.0")
        || clean.contains("gemini-1.5")
        || clean.contains("gemini-3")
        || clean.contains("gpt-4.1")
        || clean.contains("llama-4-maverick")
        || clean.contains("minimax-m1")
    {
        1_000_000
    } else if clean.contains("gpt-5") {
        400_000
    } else if clean.contains("grok-4")
        || clean.contains("kimi-k2")
        || clean.contains("qwen3")
        || clean.contains("codestral")
    {
        256_000
    } else if clean.contains("claude")
        || clean.contains("o3")
        || clean.contains("o4-mini")
        || clean.contains("o1")
    {
        200_000
    } else if clean.contains("gpt-4o")
        || clean.contains("gpt-4-turbo")
        || clean.contains("deepseek")
        || clean.contains("llama-3.3")
        || clean.contains("llama-3.1")
        || clean.contains("mistral-large")
        || clean.contains("grok-3")
        || clean.contains("glm-4")
    {
        128_000
    } else if clean.contains("gpt-3.5")
        || clean.contains("3b")
        || clean.contains("7b")
        || clean.contains("8b")
    {
        32_000
    } else {
        128_000
    }
}

/// Deterministic 64-bit FNV-1a hash used for cache-affinity Rendezvous hashing.
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in data {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn make_target_key(provider_id: &str, account_id: Option<&str>, model: &str) -> String {
    format!(
        "{}|{}|{}",
        canonical_provider_key(provider_id),
        account_id.unwrap_or(""),
        model.trim().to_ascii_lowercase()
    )
}

fn infer_provider_for_model(model: &str, accounts: &[ProviderAccountConfig]) -> Option<String> {
    // 1. Check configured accounts whose explicit models list contains `model`.
    for acc in accounts.iter().filter(|a| a.enabled) {
        if !acc.models.is_empty() && crate::accounts::account_supports_model(acc, model) {
            return Some(acc.provider_id.clone());
        }
    }
    // 2. Check global catalog intersecting configured accounts.
    let specs = ProviderRegistry::global().find_providers_for_model(model);
    for spec in &specs {
        if let Some(acc) = accounts
            .iter()
            .find(|a| a.enabled && providers_match(&a.provider_id, &spec.id))
        {
            return Some(acc.provider_id.clone());
        }
    }
    specs.first().map(|s| s.id.clone())
}
