use std::collections::HashMap;
use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use serde_json::json;
use ur_core::{
    CanonicalMessage, CanonicalRequest, CanonicalTool, CircuitState, ComboConfig, ComboStrategy,
    ComboTarget, ContentPart, ProfileConfig, ProviderAccountConfig, ResilienceConfig, RewriteOp,
    RoutingRule, RuleCondition, RuleMatchKind, RuleOperator, ScenarioRoutingConfig, ThinkingConfig,
    ThinkingLevel, UltimateConfig, WireFormat,
};

use crate::accounts::{AccountSelectionPolicy, AccountSelector};
use crate::combos::{ComboContext, ComboResolver, ExecutionMode, estimate_model_context_window};
use crate::engine::{RouteInput, RoutingEngine, extract_subagent_model_tag};
use crate::resilience::{ProviderCircuitState, ResilienceTracker, parse_retry_after_header};
use crate::rules::{
    RouteContext, apply_rewrite_ops, evaluate_condition, evaluate_custom_router_js_with_timeout,
    evaluate_rules, evaluate_script_expression,
};

fn make_account(id: &str, provider_id: &str, priority: i32) -> ProviderAccountConfig {
    ProviderAccountConfig {
        id: id.to_string(),
        provider_id: provider_id.to_string(),
        label: format!("{provider_id} ({id})"),
        enabled: true,
        priority,
        weight: 1,
        api_key: Some(format!("sk-test-{id}")),
        ..Default::default()
    }
}

fn make_target(target: &str, priority: i32, weight: u32) -> ComboTarget {
    ComboTarget {
        target: target.to_string(),
        account_id: None,
        model: None,
        weight,
        priority,
        enabled: true,
        role: None,
    }
}

// ── 1. Three-Layer Resilience Engine Tests ─────────────────────────────────────

#[test]
fn circuit_breaker_transitions_closed_degraded_open_half_open_closed_and_reopen() {
    let cfg = ResilienceConfig {
        circuit_breaker_failure_threshold: 4,
        circuit_breaker_reset_secs: 60,
        cooldown_base_secs: 5,
        cooldown_max_secs: 300,
        ..Default::default()
    };
    let tracker = ResilienceTracker::new(cfg);
    let t0 = Utc::now();

    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t0),
        ProviderCircuitState::Closed
    );
    assert!(tracker.is_available_at("anthropic", "anth_1", "claude-sonnet-4-6", t0));

    // 1st 503 failure -> still Closed (degraded_threshold = 4/2 = 2)
    tracker.record_failure_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        Some(503),
        None,
        "service unavailable",
        t0,
    );
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t0),
        ProviderCircuitState::Closed
    );

    // 2nd failure -> Closed -> Degraded
    tracker.record_failure_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        Some(503),
        None,
        "service unavailable",
        t0 + Duration::seconds(1),
    );
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t0 + Duration::seconds(1)),
        ProviderCircuitState::Degraded
    );
    assert!(tracker.is_available_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        t0 + Duration::seconds(1)
    ));

    // 3rd failure -> stays Degraded
    tracker.record_failure_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        Some(529),
        None,
        "overloaded",
        t0 + Duration::seconds(2),
    );
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t0 + Duration::seconds(2)),
        ProviderCircuitState::Degraded
    );

    // 4th failure -> reaches threshold -> Degraded -> Open
    let t_open = t0 + Duration::seconds(3);
    tracker.record_failure_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        Some(500),
        None,
        "internal error",
        t_open,
    );
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_open),
        ProviderCircuitState::Open
    );
    assert!(!tracker.is_available_at("anthropic", "anth_1", "claude-sonnet-4-6", t_open));

    // Still Open at t_open + 59s
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_open + Duration::seconds(59)),
        ProviderCircuitState::Open
    );
    assert!(!tracker.is_available_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        t_open + Duration::seconds(59)
    ));

    // Transitions Open -> HalfOpen at t_open + 60s and allows probe request
    let t_half = t_open + Duration::seconds(60);
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_half),
        ProviderCircuitState::HalfOpen
    );
    assert!(tracker.is_available_at("anthropic", "anth_1", "claude-sonnet-4-6", t_half));

    // Probe failure immediately re-opens HalfOpen -> Open
    tracker.record_failure_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        Some(503),
        None,
        "probe failed",
        t_half + Duration::seconds(1),
    );
    let t_reopen = t_half + Duration::seconds(1);
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_reopen),
        ProviderCircuitState::Open
    );

    // After another reset window -> HalfOpen again, then probe succeeds -> Closed
    let t_half2 = t_reopen + Duration::seconds(60);
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_half2),
        ProviderCircuitState::HalfOpen
    );
    tracker.record_success_at(
        "anthropic",
        "anth_1",
        "claude-sonnet-4-6",
        240,
        1_200,
        0.02,
        t_half2 + Duration::seconds(1),
    );
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t_half2 + Duration::seconds(1)),
        ProviderCircuitState::Closed
    );

    let info = tracker.provider_circuit_info_at("anthropic", t_half2 + Duration::seconds(1));
    assert_eq!(info.consecutive_failures, 0);
    assert_eq!(info.latency_ewma_ms, Some(240.0));
}

#[test]
fn exponential_account_cooldown_retry_after_and_per_model_lockout_isolation() {
    let cfg = ResilienceConfig {
        circuit_breaker_failure_threshold: 5,
        circuit_breaker_reset_secs: 60,
        cooldown_base_secs: 5,
        cooldown_max_secs: 25,
        ..Default::default()
    };
    let tracker = ResilienceTracker::new(cfg);
    let t0 = Utc::now();

    // 1st 429 on acc1 -> 5 * 2^0 = 5s cooldown; acc2 remains available!
    tracker.record_failure_at(
        "openai",
        "acc1",
        "gpt-4o",
        Some(429),
        None,
        "rate limited",
        t0,
    );
    assert!(!tracker.is_available_at("openai", "acc1", "gpt-4o", t0 + Duration::seconds(4)));
    assert!(tracker.is_available_at("openai", "acc2", "gpt-4o", t0 + Duration::seconds(4)));
    assert!(tracker.is_available_at("openai", "acc1", "gpt-4o", t0 + Duration::seconds(5)));
    assert_eq!(
        tracker.provider_circuit_state_at("openai", t0),
        ProviderCircuitState::Closed
    );

    // 2nd 429 on acc1 -> 5 * 2^1 = 10s
    let t1 = t0 + Duration::seconds(6);
    tracker.record_failure_at(
        "openai",
        "acc1",
        "gpt-4o",
        Some(429),
        None,
        "rate limited",
        t1,
    );
    assert!(!tracker.is_available_at("openai", "acc1", "gpt-4o", t1 + Duration::seconds(9)));
    assert!(tracker.is_available_at("openai", "acc1", "gpt-4o", t1 + Duration::seconds(10)));

    // 3rd 429 on acc1 -> 5 * 2^2 = 20s
    let t2 = t1 + Duration::seconds(11);
    tracker.record_failure_at(
        "openai",
        "acc1",
        "gpt-4o",
        Some(429),
        None,
        "rate limited",
        t2,
    );
    assert!(!tracker.is_available_at("openai", "acc1", "gpt-4o", t2 + Duration::seconds(19)));
    assert!(tracker.is_available_at("openai", "acc1", "gpt-4o", t2 + Duration::seconds(20)));

    // 4th 429 -> capped at cooldown_max_secs = 25s
    let t3 = t2 + Duration::seconds(21);
    tracker.record_failure_at(
        "openai",
        "acc1",
        "gpt-4o",
        Some(429),
        None,
        "rate limited",
        t3,
    );
    assert!(!tracker.is_available_at("openai", "acc1", "gpt-4o", t3 + Duration::seconds(24)));
    assert!(tracker.is_available_at("openai", "acc1", "gpt-4o", t3 + Duration::seconds(25)));

    // Exact Retry-After header override (42 seconds)
    let t4 = t3 + Duration::seconds(30);
    tracker.record_failure_at(
        "openai",
        "acc1",
        "gpt-4o",
        Some(429),
        Some(42),
        "rate limited",
        t4,
    );
    assert!(!tracker.is_available_at("openai", "acc1", "gpt-4o", t4 + Duration::seconds(41)));
    assert!(tracker.is_available_at("openai", "acc1", "gpt-4o", t4 + Duration::seconds(42)));

    // Layer 3: Per-model lockout on 404 does NOT poison other models on acc2 or trip circuit!
    tracker.record_failure_at(
        "openai",
        "acc2",
        "o3-nonexistent",
        Some(404),
        None,
        "model_not_found",
        t4,
    );
    assert!(tracker.is_model_locked_at("acc2", "o3-nonexistent", t4 + Duration::seconds(1)));
    assert!(!tracker.is_available_at(
        "openai",
        "acc2",
        "o3-nonexistent",
        t4 + Duration::seconds(1)
    ));
    assert!(tracker.is_available_at("openai", "acc2", "gpt-4o", t4 + Duration::seconds(1)));
    assert_eq!(
        tracker.provider_circuit_state_at("openai", t4 + Duration::seconds(1)),
        ProviderCircuitState::Closed
    );

    // Layer 3: 400 unsupported model & 429 per-model quota exhaustion also isolate per model!
    tracker.record_failure_at(
        "openai",
        "acc2",
        "gpt-5-pro",
        Some(400),
        Some(120),
        "unsupported model for tier",
        t4,
    );
    assert!(!tracker.is_available_at("openai", "acc2", "gpt-5-pro", t4 + Duration::seconds(10)));
    assert!(tracker.is_available_at("openai", "acc2", "gpt-4o", t4 + Duration::seconds(10)));

    tracker.record_failure_at(
        "openai",
        "acc2",
        "o3",
        Some(429),
        Some(90),
        "per-model quota exhausted",
        t4,
    );
    assert!(!tracker.is_available_at("openai", "acc2", "o3", t4 + Duration::seconds(10)));
    assert!(tracker.is_available_at("openai", "acc2", "gpt-4o", t4 + Duration::seconds(10)));

    // Manual reset_circuit works immediately
    for i in 0..5 {
        tracker.record_failure_at(
            "anthropic",
            "anth1",
            "claude-sonnet-4-6",
            Some(500),
            None,
            "boom",
            t4 + Duration::seconds(i),
        );
    }
    assert_eq!(
        tracker.provider_circuit_state_at("anthropic", t4 + Duration::seconds(5)),
        ProviderCircuitState::Open
    );
    tracker.reset_circuit("anthropic");
    assert_eq!(
        tracker.provider_circuit_state("anthropic"),
        ProviderCircuitState::Closed
    );

    // Retry-After header parsing
    assert_eq!(parse_retry_after_header("37", t0), Some(37));
    let future_rfc3339 = (t0 + Duration::seconds(120)).to_rfc3339();
    assert!(parse_retry_after_header(&future_rfc3339, t0).unwrap() >= 119);
}

#[test]
fn health_snapshots_report_metrics_and_quota_remaining() {
    let tracker = ResilienceTracker::default();
    let mut acc = make_account("anth_primary", "anthropic", 10);
    acc.quota_rpm = Some(10);
    acc.quota_tpm = Some(100_000);
    acc.daily_budget_usd = Some(10.0);

    let now = Utc::now();
    tracker.record_success_at(
        "anthropic",
        "anth_primary",
        "claude-sonnet-4-6",
        200,
        10_000,
        2.0,
        now,
    );
    tracker.record_success_at(
        "anthropic",
        "anth_primary",
        "claude-sonnet-4-6",
        400,
        20_000,
        3.0,
        now,
    );

    let snaps = tracker.health_snapshots_at(&[acc], now);
    assert_eq!(snaps.len(), 1);
    let s = &snaps[0];
    assert_eq!(s.account_id, "anth_primary");
    assert_eq!(s.circuit_state, CircuitState::Closed);
    assert_eq!(s.requests_last_minute, 2);
    assert_eq!(s.tokens_last_minute, 30_000);
    assert!((s.daily_spend_usd - 5.0).abs() < 1e-9);
    // Remaining: RPM 80%, TPM 70%, Budget 50% -> min is 50%
    assert!((s.quota_remaining_pct.unwrap() - 50.0).abs() < 1e-6);
    // EWMA: 200 then 0.25*400 + 0.75*200 = 250
    assert!((s.avg_latency_ms.unwrap() - 250.0).abs() < 1e-6);
}

// ── 2. Multi-Account Rotation & Quota Guard Tests ──────────────────────────────

#[test]
fn multi_account_fill_first_spills_on_rpm_tpm_budget_and_cooldown() {
    let tracker = ResilienceTracker::default();
    let selector = AccountSelector::new();
    let now = Utc::now();

    let mut primary = make_account("acc_primary", "openai", 10);
    primary.quota_rpm = Some(2);
    primary.daily_budget_usd = Some(5.0);

    let mut secondary = make_account("acc_secondary", "openai", 20);
    secondary.quota_tpm = Some(10_000);

    let accounts = vec![secondary.clone(), primary.clone()];

    // Initially saturates primary (lower priority number = higher priority)
    let first = selector
        .select_account(
            "openai",
            "gpt-4o",
            &accounts,
            &tracker,
            AccountSelectionPolicy::FillFirst,
            1_000,
            false,
        )
        .unwrap();
    assert_eq!(first.id, "acc_primary");

    // Exhaust primary RPM (2 requests)
    tracker.record_success_at("openai", "acc_primary", "gpt-4o", 150, 500, 1.0, now);
    tracker.record_success_at("openai", "acc_primary", "gpt-4o", 150, 500, 1.0, now);

    // Must spill to secondary now
    let spilled = selector.select_accounts_at(
        "openai",
        "gpt-4o",
        &accounts,
        &tracker,
        AccountSelectionPolicy::FillFirst,
        1_000,
        false,
        now,
    );
    assert_eq!(spilled.len(), 1);
    assert_eq!(spilled[0].id, "acc_secondary");

    // Exhaust secondary TPM (8_000 used + 3_000 estimated > 10_000)
    selector.record_usage_at("acc_secondary", 8_000, 0.5, now);
    let over_tpm = selector.select_accounts_at(
        "openai",
        "gpt-4o",
        &accounts,
        &tracker,
        AccountSelectionPolicy::FillFirst,
        3_000,
        false,
        now,
    );
    assert!(over_tpm.is_empty());

    // After 61 seconds RPM/TPM windows expire, primary budget test ($5 spent >= $5 budget)
    let later = now + Duration::seconds(61);
    selector.record_usage_at("acc_primary", 100, 5.0, later);
    let budget_guarded = selector.select_accounts_at(
        "openai",
        "gpt-4o",
        &accounts,
        &tracker,
        AccountSelectionPolicy::FillFirst,
        1_000,
        false,
        later,
    );
    assert_eq!(budget_guarded.len(), 1);
    assert_eq!(budget_guarded[0].id, "acc_secondary");
}

#[test]
fn multi_account_sticky_round_robin_and_simulate_side_effect_free() {
    let tracker = ResilienceTracker::default();
    let selector = AccountSelector::new();
    let accounts = vec![
        make_account("acc_a", "anthropic", 10),
        make_account("acc_b", "anthropic", 20),
    ];
    let policy = AccountSelectionPolicy::StickyRoundRobin { sticky_limit: 3 };

    // Simulate 5 times must NOT advance state (always predicts acc_a)
    for _ in 0..5 {
        let sim = selector
            .select_account(
                "anthropic",
                "claude-sonnet-4-6",
                &accounts,
                &tracker,
                policy,
                100,
                true,
            )
            .unwrap();
        assert_eq!(sim.id, "acc_a");
    }

    // Real requests: 3x acc_a, then 3x acc_b, then back to acc_a
    let mut picked = Vec::new();
    for _ in 0..7 {
        let acc = selector
            .select_account(
                "anthropic",
                "claude-sonnet-4-6",
                &accounts,
                &tracker,
                policy,
                100,
                false,
            )
            .unwrap();
        picked.push(acc.id);
    }
    assert_eq!(
        picked,
        vec![
            "acc_a", "acc_a", "acc_a", "acc_b", "acc_b", "acc_b", "acc_a"
        ]
    );

    // If acc_a cools down, immediately shifts to acc_b
    tracker.record_failure(
        "anthropic",
        "acc_a",
        "claude-sonnet-4-6",
        Some(429),
        Some(60),
        "429",
    );
    let shifted = selector
        .select_account(
            "anthropic",
            "claude-sonnet-4-6",
            &accounts,
            &tracker,
            policy,
            100,
            false,
        )
        .unwrap();
    assert_eq!(shifted.id, "acc_b");
}

#[test]
fn multi_account_weighted_least_used_and_alias_matching() {
    let tracker = ResilienceTracker::default();
    let selector = AccountSelector::new();

    let mut heavy = make_account("heavy", "gemini", 10);
    heavy.weight = 90;
    let mut light = make_account("light", "gemini", 20);
    light.weight = 10;
    let accounts = vec![heavy, light];

    // Query using alias `"google"` -> matches `"gemini"` accounts!
    let mut heavy_hits = 0usize;
    for _ in 0..400 {
        let chosen = selector
            .select_account(
                "google",
                "gemini-2.5-pro",
                &accounts,
                &tracker,
                AccountSelectionPolicy::Weighted,
                0,
                false,
            )
            .unwrap();
        if chosen.id == "heavy" {
            heavy_hits += 1;
        }
    }
    assert!(
        heavy_hits > 300,
        "expected ~90% heavy hits, got {heavy_hits}/400"
    );

    // LeastUsed selects the less-used account
    selector.record_usage("heavy", 100, 0.01);
    selector.record_usage("heavy", 100, 0.01);
    let least = selector
        .select_account(
            "google",
            "gemini-2.5-pro",
            &accounts,
            &tracker,
            AccountSelectionPolicy::LeastUsed,
            0,
            false,
        )
        .unwrap();
    assert_eq!(least.id, "light");
}

// ── 3. CCR Rules, ModelPrefix, Sandboxed Scripts & RewriteOps Tests ────────────

#[test]
fn evaluates_all_10_ccr_rule_operators_and_headers() {
    let mut headers = HashMap::new();
    headers.insert("X-Tenant-Tier".to_string(), "Enterprise".to_string());

    let ctx = RouteContext {
        model: "claude-sonnet-4-6".into(),
        scenario: "longContext".into(),
        estimated_tokens: 75_000,
        system: "You are a senior Rust systems architect.".into(),
        prompt: "Please refactor the async router module".into(),
        last_message: "Please refactor the async router module".into(),
        has_images: false,
        has_tools: true,
        has_thinking: true,
        is_web_search: false,
        is_background: false,
        tool_count: 6,
        message_count: 14,
        stream: true,
        profile: Some("coding".into()),
        client_format: "anthropic-messages".into(),
        session_id: Some("sess_42".into()),
        headers,
    };

    let cases = vec![
        (
            "model",
            RuleOperator::Eq,
            json!("claude-sonnet-4-6"),
            false,
            true,
        ),
        ("model", RuleOperator::Neq, json!("gpt-4o"), false, true),
        (
            "prompt",
            RuleOperator::Contains,
            json!("REFACTOR"),
            true,
            true,
        ),
        (
            "prompt",
            RuleOperator::NotContains,
            json!("python"),
            false,
            true,
        ),
        (
            "model",
            RuleOperator::StartsWith,
            json!("claude-"),
            false,
            true,
        ),
        ("model", RuleOperator::EndsWith, json!("-4-6"), false, true),
        (
            "system",
            RuleOperator::Regex,
            json!(r"rust\s+systems"),
            true,
            true,
        ),
        ("tokens", RuleOperator::Gt, json!(60_000), false, true),
        ("tool_count", RuleOperator::Lt, json!(10), false, true),
        (
            "scenario",
            RuleOperator::In,
            json!(["think", "longContext"]),
            false,
            true,
        ),
        (
            "header.x-tenant-tier",
            RuleOperator::Eq,
            json!("enterprise"),
            true,
            true,
        ),
        ("has_tools", RuleOperator::Eq, json!(true), false, true),
        ("tokens", RuleOperator::Lt, json!(10_000), false, false),
    ];

    for (field, op, val, ci, expected) in cases {
        let cond = RuleCondition {
            field: field.into(),
            operator: op,
            value: val,
            case_insensitive: ci,
        };
        assert_eq!(
            evaluate_condition(&cond, &ctx),
            expected,
            "failed for field={field} op={op:?}"
        );
    }
}

#[test]
fn model_prefix_rule_strips_prefix_and_substitutes_target() {
    let rules = vec![
        RoutingRule {
            id: "r_disabled".into(),
            name: "Disabled".into(),
            enabled: false,
            priority: 1,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: vec![],
            model_prefix: Some("fast/".into()),
            script: None,
            target: "openai,gpt-4o".into(),
            fallback_targets: vec![],
            rewrite_ops: vec![],
        },
        RoutingRule {
            id: "r_fast".into(),
            name: "Fast Prefix".into(),
            enabled: true,
            priority: 10,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: vec![],
            model_prefix: Some("fast/".into()),
            script: None,
            target: "groq,*".into(),
            fallback_targets: vec!["together,{model}".into()],
            rewrite_ops: vec![],
        },
    ];

    let ctx = RouteContext {
        model: "fast/llama-3.3-70b".into(),
        ..Default::default()
    };

    let matched = evaluate_rules(&rules, &ctx).expect("should match fast/ prefix");
    assert_eq!(matched.rule_id, "r_fast");
    assert_eq!(matched.target, "groq,llama-3.3-70b");
    assert_eq!(matched.fallback_targets, vec!["together,llama-3.3-70b"]);
    assert_eq!(matched.stripped_model.as_deref(), Some("llama-3.3-70b"));
}

#[test]
fn sandboxed_script_evaluator_handles_expressions_and_safety_bounds() {
    let mut headers = HashMap::new();
    headers.insert("x-tier".into(), "pro".into());

    let ctx = RouteContext {
        model: "claude-sonnet-4-6".into(),
        scenario: "default".into(),
        estimated_tokens: 72_000,
        prompt: "Please refactor the database connection pool".into(),
        has_images: false,
        has_tools: true,
        message_count: 12,
        tool_count: 4,
        headers,
        ..Default::default()
    };

    assert!(evaluate_script_expression("tokens > 60000 && has_tools", &ctx).unwrap());
    assert!(
        evaluate_script_expression(r#"model.startsWith("claude-") && !has_images"#, &ctx).unwrap()
    );
    assert!(evaluate_script_expression(r#"prompt.includes("refactor")"#, &ctx).unwrap());
    assert!(evaluate_script_expression("message_count >= 10", &ctx).unwrap());
    assert!(
        evaluate_script_expression(
            r#"header["x-tier"] == "pro" && model in ["claude-sonnet-4-6", "o3"]"#,
            &ctx
        )
        .unwrap()
    );
    assert!(
        evaluate_script_expression(r#"prompt.toLowerCase().matches("refactor.*pool")"#, &ctx)
            .unwrap()
    );
    assert!(!evaluate_script_expression("tokens < 1000 || has_images", &ctx).unwrap());

    // Safety: division by zero, bad syntax, deep nesting, huge script -> Err, zero panics
    assert!(evaluate_script_expression("tokens / 0 > 1", &ctx).is_err());
    assert!(evaluate_script_expression("tokens > &&", &ctx).is_err());
    let deep = format!("{}true{}", "(".repeat(64), ")".repeat(64));
    assert!(evaluate_script_expression(&deep, &ctx).is_err());
    let huge = "a".repeat(5_000);
    assert!(evaluate_script_expression(&huge, &ctx).is_err());

    // Rule evaluation fails closed on invalid script
    let bad_rule = RoutingRule {
        id: "r_bad".into(),
        name: "Bad Script".into(),
        enabled: true,
        priority: 1,
        match_kind: RuleMatchKind::Script,
        conditions: vec![],
        model_prefix: None,
        script: Some("1 / 0 == 0".into()),
        target: "openai,gpt-4o".into(),
        fallback_targets: vec![],
        rewrite_ops: vec![],
    };
    assert!(evaluate_rules(&[bad_rule], &ctx).is_none());
}

#[test]
fn apply_rewrite_ops_mutates_canonical_request_and_headers() {
    let mut req = CanonicalRequest {
        model: "claude-sonnet-4-6".into(),
        system: Some("Base system.".into()),
        ..Default::default()
    };
    let mut headers = HashMap::new();
    headers.insert("X-Remove-Me".into(), "old".into());

    let ops = vec![
        RewriteOp::SetModel {
            model: "claude-opus-4-6".into(),
        },
        RewriteOp::SetTemperature { value: 0.2 },
        RewriteOp::SetMaxTokens { value: 8_192 },
        RewriteOp::PrependSystem {
            text: "Top instruction.".into(),
        },
        RewriteOp::AppendSystem {
            text: "Bottom instruction.".into(),
        },
        RewriteOp::SetThinking {
            enabled: true,
            budget_tokens: Some(16_384),
            effort: Some("high".into()),
        },
        RewriteOp::SetHeader {
            name: "X-Routed-By".into(),
            value: "ur-routing".into(),
        },
        RewriteOp::RemoveHeader {
            name: "x-remove-me".into(),
        },
        RewriteOp::SetExtraParam {
            key: "parallel_tool_calls".into(),
            value: json!(true),
        },
    ];

    apply_rewrite_ops(&mut req, &mut headers, &ops);

    assert_eq!(req.model, "claude-opus-4-6");
    assert_eq!(req.temperature, Some(0.2));
    assert_eq!(req.max_tokens, Some(8_192));
    assert_eq!(
        req.system.as_deref(),
        Some("Top instruction.\nBase system.\nBottom instruction.")
    );
    assert_eq!(
        req.thinking,
        Some(ThinkingConfig {
            enabled: true,
            budget_tokens: Some(16_384),
            effort: Some("high".into()),
        })
    );
    assert_eq!(
        headers.get("X-Routed-By").map(String::as_str),
        Some("ur-routing")
    );
    assert!(!headers.contains_key("X-Remove-Me"));
    assert_eq!(
        req.extra_params.get("parallel_tool_calls"),
        Some(&json!(true))
    );
}

#[tokio::test]
async fn custom_router_js_bridge_executes_and_fails_open() {
    let ctx = RouteContext {
        model: "claude-sonnet-4-6".into(),
        estimated_tokens: 90_000,
        ..Default::default()
    };

    // Non-existent path fails open cleanly
    let missing = evaluate_custom_router_js_with_timeout(
        std::path::Path::new("/nonexistent/custom-router-does-not-exist.js"),
        &ctx,
        StdDuration::from_millis(500),
    )
    .await;
    assert_eq!(missing, None);

    // If `node` is installed in the test environment, test real CJS execution & timeout fail-open.
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let dir = std::env::temp_dir().join(format!("ur_routing_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let script_path = dir.join("custom_router.cjs");
        std::fs::write(
            &script_path,
            r#"module.exports = async (req) => {
                if (req.tokenCount > 50000) return "google,gemini-2.5-pro";
                return null;
            };"#,
        )
        .unwrap();

        let res = evaluate_custom_router_js_with_timeout(
            &script_path,
            &ctx,
            StdDuration::from_millis(1_500),
        )
        .await;
        assert_eq!(res.as_deref(), Some("google,gemini-2.5-pro"));

        // Timeout test -> fails open to None
        let slow_path = dir.join("slow_router.cjs");
        std::fs::write(
            &slow_path,
            r#"module.exports = async () => {
                await new Promise(r => setTimeout(r, 2000));
                return "openai,gpt-4o";
            };"#,
        )
        .unwrap();
        let timed_out =
            evaluate_custom_router_js_with_timeout(&slow_path, &ctx, StdDuration::from_millis(120))
                .await;
        assert_eq!(timed_out, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ── 4. ALL 22 ComboStrategy Variants Tests ─────────────────────────────────────

#[test]
fn all_22_combo_strategies_resolve_correctly() {
    let resolver = ComboResolver::new();
    let selector = AccountSelector::new();
    let now = Utc::now();

    // Shared multi-account setup for quota/expiry/latency/cost/context testing.
    let mut acc_anth = make_account("acc_anth", "anthropic", 10);
    acc_anth.quota_rpm = Some(100);
    acc_anth.oauth_expires_at = Some(now + Duration::hours(6));

    let mut acc_oai = make_account("acc_oai", "openai", 20);
    acc_oai.quota_rpm = Some(100);
    acc_oai.oauth_expires_at = Some(now + Duration::hours(1)); // expires soonest!

    let mut acc_gem = make_account("acc_gem", "gemini", 30);
    acc_gem.quota_rpm = Some(100);

    let mut acc_ds = make_account("acc_ds", "deepseek", 40);
    acc_ds.quota_rpm = Some(100);

    let accounts = vec![acc_anth, acc_oai, acc_gem, acc_ds];

    let tracker = ResilienceTracker::default();
    // Seed latency & usage stats
    // anthropic: 400ms latency, 50 reqs (50% headroom)
    for _ in 0..50 {
        tracker.record_success_at(
            "anthropic",
            "acc_anth",
            "claude-opus-4-1",
            400,
            1_000,
            0.05,
            now - Duration::seconds(5),
        );
    }
    // openai: 120ms latency, 10 reqs (90% headroom), older window entry (resets sooner!)
    for _ in 0..10 {
        tracker.record_success_at(
            "openai",
            "acc_oai",
            "gpt-4o",
            120,
            1_000,
            0.02,
            now - Duration::seconds(50),
        );
    }
    // deepseek: 80ms latency, 2 reqs (98% headroom), cheapest pricing!
    for _ in 0..2 {
        tracker.record_success_at(
            "deepseek",
            "acc_ds",
            "deepseek-v3",
            80,
            1_000,
            0.001,
            now - Duration::seconds(10),
        );
    }
    // gemini: 250ms latency, 0 reqs (100% headroom, 2M context window)

    let standard_targets = vec![
        make_target("anthropic,claude-opus-4-1", 10, 10),
        make_target("openai,gpt-4o", 20, 80),
        make_target("gemini,gemini-2.5-pro", 30, 5),
        make_target("deepseek,deepseek-v3", 40, 5),
    ];

    let mk_combo = |id: &str, strategy: ComboStrategy, targets: Vec<ComboTarget>| ComboConfig {
        id: id.into(),
        name: id.into(),
        strategy,
        targets,
        judge_model: None,
        sticky_limit: 2,
        max_retries: 3,
        enabled: true,
    };

    // Verify exhaustive coverage of ComboStrategy::all().len() == 22
    assert_eq!(ComboStrategy::all().len(), 22);

    // 1. Priority
    let c = mk_combo("c_prio", ComboStrategy::Priority, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "claude-opus-4-1");
    assert_eq!(r.candidates[3].model, "deepseek-v3");

    // 2. Fallback (preserves explicit array order even if priority differs)
    let fb_targets = vec![
        make_target("deepseek,deepseek-v3", 99, 1),
        make_target("anthropic,claude-opus-4-1", 1, 1),
    ];
    let c = mk_combo("c_fb", ComboStrategy::Fallback, fb_targets);
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "deepseek-v3");
    assert_eq!(r.candidates[1].model, "claude-opus-4-1");

    // 3. RoundRobin (sticky_limit = 2, simulate has zero side effects)
    let rr_targets = vec![
        make_target("anthropic,claude-opus-4-1", 10, 1),
        make_target("openai,gpt-4o", 20, 1),
    ];
    let c = mk_combo("c_rr", ComboStrategy::RoundRobin, rr_targets);
    let sim_ctx = ComboContext {
        simulate: true,
        ..Default::default()
    };
    assert_eq!(
        resolver
            .resolve_at(&c, &accounts, &tracker, &selector, &sim_ctx, now)
            .candidates[0]
            .model,
        "claude-opus-4-1"
    );
    let seq: Vec<String> = (0..5)
        .map(|_| {
            resolver
                .resolve_at(
                    &c,
                    &accounts,
                    &tracker,
                    &selector,
                    &ComboContext::default(),
                    now,
                )
                .candidates[0]
                .model
                .clone()
        })
        .collect();
    assert_eq!(
        seq,
        vec![
            "claude-opus-4-1",
            "claude-opus-4-1",
            "gpt-4o",
            "gpt-4o",
            "claude-opus-4-1"
        ]
    );

    // 4. Weighted
    let w_targets = vec![
        make_target("openai,gpt-4o", 10, 90),
        make_target("anthropic,claude-opus-4-1", 20, 10),
    ];
    let c = mk_combo("c_w", ComboStrategy::Weighted, w_targets);
    let oai_wins = (0..300)
        .filter(|_| {
            resolver
                .resolve_at(
                    &c,
                    &accounts,
                    &tracker,
                    &selector,
                    &ComboContext::default(),
                    now,
                )
                .candidates[0]
                .model
                == "gpt-4o"
        })
        .count();
    assert!(
        oai_wins > 220,
        "expected ~90% wins for weight 90, got {oai_wins}"
    );

    // 5. P2c (with 2 targets, picks lower EWMA latency / load every time!)
    let p2c_targets = vec![
        make_target("anthropic,claude-opus-4-1", 10, 1), // 400ms + 50 rpm
        make_target("deepseek,deepseek-v3", 20, 1),      // 80ms + 2 rpm
    ];
    let c = mk_combo("c_p2c", ComboStrategy::P2c, p2c_targets);
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "deepseek-v3");

    // 6. Random
    let c = mk_combo("c_rand", ComboStrategy::Random, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates.len(), 4);

    // 7. LeastUsed (gemini has 0 reqs, deepseek has 2)
    let c = mk_combo("c_lu", ComboStrategy::LeastUsed, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gemini-2.5-pro");
    assert_eq!(r.candidates[1].model, "deepseek-v3");

    // 8. CostOptimized (deepseek-v3 is $0.27/$1.10 vs gemini $1.25/$10 vs gpt-4o $2.50/$10 vs opus-4-1 $15/$75)
    let c = mk_combo(
        "c_cost",
        ComboStrategy::CostOptimized,
        standard_targets.clone(),
    );
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "deepseek-v3");
    assert_eq!(r.candidates.last().unwrap().model, "claude-opus-4-1");

    // 9. Latency (deepseek 80ms < openai 120ms < anthropic 400ms < unknown 500ms)
    let c = mk_combo("c_lat", ComboStrategy::Latency, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "deepseek-v3");
    assert_eq!(r.candidates[1].model, "gpt-4o");

    // 10. ResetAware (gemini unused = 0s reset & 100% headroom; between used ones, openai resets in 10s vs anth in 55s)
    let c = mk_combo("c_ra", ComboStrategy::ResetAware, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gemini-2.5-pro");
    let oai_pos = r
        .candidates
        .iter()
        .position(|x| x.model == "gpt-4o")
        .unwrap();
    let anth_pos = r
        .candidates
        .iter()
        .position(|x| x.model == "claude-opus-4-1")
        .unwrap();
    assert!(
        oai_pos < anth_pos,
        "soonest-resetting openai should rank before anthropic"
    );

    // 11. ResetWindow (lowest window utilization first: gemini 0% < deepseek 2% < openai 10% < anthropic 50%)
    let c = mk_combo("c_rw", ComboStrategy::ResetWindow, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gemini-2.5-pro");
    assert_eq!(r.candidates[3].model, "claude-opus-4-1");

    // 12. ExpiryFirst (openai expires in 1h < anthropic in 6h < non-expiring gemini/deepseek)
    let c = mk_combo(
        "c_exp",
        ComboStrategy::ExpiryFirst,
        standard_targets.clone(),
    );
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gpt-4o");
    assert_eq!(r.candidates[1].model, "claude-opus-4-1");

    // 13. Headroom (gemini 100% > deepseek 98% > openai 90% > anthropic 50%)
    let c = mk_combo("c_hr", ComboStrategy::Headroom, standard_targets.clone());
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gemini-2.5-pro");
    assert_eq!(r.candidates[1].model, "deepseek-v3");

    // 14. QuotaWeighted (statistically favors high headroom over depleted account)
    let qw_tracker = ResilienceTracker::default();
    let mut depleted = make_account("dep", "anthropic", 10);
    depleted.quota_rpm = Some(100);
    for _ in 0..98 {
        qw_tracker.record_success_at("anthropic", "dep", "claude-opus-4-1", 100, 10, 0.0, now);
    }
    let mut fresh = make_account("fresh", "openai", 20);
    fresh.quota_rpm = Some(100);
    let qw_accounts = vec![depleted, fresh];
    let c = mk_combo(
        "c_qw",
        ComboStrategy::QuotaWeighted,
        vec![
            make_target("anthropic,claude-opus-4-1", 10, 1),
            make_target("openai,gpt-4o", 20, 1),
        ],
    );
    let fresh_wins = (0..200)
        .filter(|_| {
            resolver
                .resolve_at(
                    &c,
                    &qw_accounts,
                    &qw_tracker,
                    &selector,
                    &ComboContext::default(),
                    now,
                )
                .candidates[0]
                .model
                == "gpt-4o"
        })
        .count();
    assert!(
        fresh_wins > 170,
        "expected fresh account to dominate quota-weighted, got {fresh_wins}"
    );

    // 15. StrictRandom (stateless across all enabled targets)
    let c = mk_combo(
        "c_sr",
        ComboStrategy::StrictRandom,
        standard_targets.clone(),
    );
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates.len(), 4);

    // 16. Auto (multi-factor scorer: fast, cheap, high-headroom deepseek beats expensive slow anthropic on text)
    let c = mk_combo("c_auto", ComboStrategy::Auto, standard_targets.clone());
    let auto_ctx = ComboContext {
        estimated_tokens: 4_000,
        session_id: Some("sess_auto_1".into()),
        ..Default::default()
    };
    let r = resolver.resolve_at(&c, &accounts, &tracker, &selector, &auto_ctx, now);
    assert_eq!(r.candidates[0].model, "deepseek-v3");
    assert!(r.candidates[0].reason.starts_with("auto score="));

    // Auto with huge context (500k tokens) + images -> gemini-2.5-pro (2M window + vision) beats deepseek (128k, no vision)!
    let vision_long_ctx = ComboContext {
        estimated_tokens: 500_000,
        has_images: true,
        ..Default::default()
    };
    let r_vl = resolver.resolve_at(&c, &accounts, &tracker, &selector, &vision_long_ctx, now);
    assert_eq!(r_vl.candidates[0].model, "gemini-2.5-pro");

    // 17. Lkgp (sticks to last known good target until it fails)
    let c = mk_combo("c_lkgp", ComboStrategy::Lkgp, standard_targets.clone());
    resolver.record_combo_success("c_lkgp", "openai", Some("acc_oai"), "gpt-4o");
    let r = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r.candidates[0].model, "gpt-4o");
    assert_eq!(r.candidates[0].reason, "last-known-good target");
    // Cooldown acc_oai -> LKGP automatically falls back to priority #1 (anthropic)
    tracker.record_failure_at(
        "openai",
        "acc_oai",
        "gpt-4o",
        Some(429),
        Some(60),
        "429",
        now,
    );
    let r_fb = resolver.resolve_at(
        &c,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    assert_eq!(r_fb.candidates[0].model, "claude-opus-4-1");
    tracker.reset_account("acc_oai");

    // 18. ContextOptimized (favors 2M gemini-2.5-pro over 128k gpt-4o when tokens = 150_000)
    assert_eq!(estimate_model_context_window("gemini-2.5-pro"), 2_000_000);
    let c = mk_combo(
        "c_ctx",
        ComboStrategy::ContextOptimized,
        standard_targets.clone(),
    );
    let ctx_big = ComboContext {
        estimated_tokens: 150_000,
        ..Default::default()
    };
    let r = resolver.resolve_at(&c, &accounts, &tracker, &selector, &ctx_big, now);
    assert_eq!(r.candidates[0].model, "gemini-2.5-pro");

    // 19. CacheOptimized (deterministic sticky affinity for same session_id across calls)
    let c = mk_combo(
        "c_cache",
        ComboStrategy::CacheOptimized,
        standard_targets.clone(),
    );
    let cache_ctx = ComboContext {
        session_id: Some("session-abc-123".into()),
        ..Default::default()
    };
    let first_pick = resolver
        .resolve_at(&c, &accounts, &tracker, &selector, &cache_ctx, now)
        .candidates[0]
        .model
        .clone();
    for _ in 0..10 {
        let again = resolver
            .resolve_at(&c, &accounts, &tracker, &selector, &cache_ctx, now)
            .candidates[0]
            .model
            .clone();
        assert_eq!(again, first_pick);
    }

    // 20. ContextRelay (uses primary below threshold, relays to overflow target above threshold)
    let mut relay_primary = make_target("anthropic,claude-opus-4-1", 10, 1);
    relay_primary.role = Some("primary".into());
    let mut relay_overflow = make_target("gemini,gemini-2.5-pro", 20, 1);
    relay_overflow.role = Some("overflow".into());
    let c = mk_combo(
        "c_relay",
        ComboStrategy::ContextRelay,
        vec![relay_primary, relay_overflow],
    );

    let small_ctx = ComboContext {
        estimated_tokens: 10_000,
        context_relay_threshold: 60_000,
        ..Default::default()
    };
    let r_small = resolver.resolve_at(&c, &accounts, &tracker, &selector, &small_ctx, now);
    assert_eq!(r_small.candidates[0].model, "claude-opus-4-1");

    let big_ctx = ComboContext {
        estimated_tokens: 80_000,
        context_relay_threshold: 60_000,
        ..Default::default()
    };
    let r_big = resolver.resolve_at(&c, &accounts, &tracker, &selector, &big_ctx, now);
    assert_eq!(r_big.candidates[0].model, "gemini-2.5-pro");

    // 21. Fusion (returns ExecutionMode::Fusion { panel, judge })
    let mut fusion_combo = mk_combo(
        "c_fusion",
        ComboStrategy::Fusion,
        vec![
            make_target("openai,gpt-4o", 10, 1),
            make_target("deepseek,deepseek-v3", 20, 1),
        ],
    );
    fusion_combo.judge_model = Some("anthropic,claude-opus-4-1".into());
    let r_fus = resolver.resolve_at(
        &fusion_combo,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    match r_fus.execution_mode {
        ExecutionMode::Fusion { panel, judge } => {
            assert_eq!(panel.len(), 2);
            assert_eq!(panel[0].model, "gpt-4o");
            assert_eq!(panel[1].model, "deepseek-v3");
            assert_eq!(judge.model, "claude-opus-4-1");
        }
        other => panic!("expected Fusion mode, got {other:?}"),
    }

    // 22. Pipeline (returns ExecutionMode::Pipeline { stages })
    let mut draft = make_target("deepseek,deepseek-v3", 10, 1);
    draft.role = Some("draft".into());
    let mut refine = make_target("anthropic,claude-opus-4-1", 20, 1);
    refine.role = Some("refine".into());
    let pipe_combo = mk_combo("c_pipe", ComboStrategy::Pipeline, vec![refine, draft]);
    let r_pipe = resolver.resolve_at(
        &pipe_combo,
        &accounts,
        &tracker,
        &selector,
        &ComboContext::default(),
        now,
    );
    match r_pipe.execution_mode {
        ExecutionMode::Pipeline { stages } => {
            assert_eq!(stages.len(), 2);
            assert_eq!(stages[0].model, "deepseek-v3");
            assert_eq!(stages[1].model, "claude-opus-4-1");
            assert!(stages[0].reason.contains("draft"));
            assert!(stages[1].reason.contains("refine"));
        }
        other => panic!("expected Pipeline mode, got {other:?}"),
    }
}

// ── 5. Full RoutingEngine Precedence & Live Simulator Tests ────────────────────

fn build_full_config() -> UltimateConfig {
    UltimateConfig {
        providers: vec![
            make_account("anth_1", "anthropic", 10),
            make_account("oai_1", "openai", 10),
            make_account("gem_1", "gemini", 10),
            make_account("ds_1", "deepseek", 10),
            make_account("groq_1", "groq", 10),
            make_account("pplx_1", "perplexity", 10),
        ],
        scenarios: ScenarioRoutingConfig {
            default: Some("anthropic,claude-sonnet-4-6".into()),
            background: Some("groq,llama-3.3-70b-versatile".into()),
            think: Some("anthropic,claude-opus-4-6(high)".into()),
            long_context: Some("gemini,gemini-2.5-pro".into()),
            long_context_threshold: 60_000,
            web_search: Some("perplexity,sonar-pro".into()),
            image: Some("openai,gpt-4o".into()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        },
        rules: vec![RoutingRule {
            id: "rule_refactor".into(),
            name: "Refactor to DeepSeek".into(),
            enabled: true,
            priority: 10,
            match_kind: RuleMatchKind::Script,
            conditions: vec![],
            model_prefix: None,
            script: Some(r#"prompt.includes("FORCE_RULE")"#.into()),
            target: "deepseek,deepseek-r1".into(),
            fallback_targets: vec!["anthropic,claude-sonnet-4-6".into()],
            rewrite_ops: vec![RewriteOp::SetTemperature { value: 0.1 }],
        }],
        combos: vec![ComboConfig {
            id: "coding-combo".into(),
            name: "coding-combo".into(),
            strategy: ComboStrategy::RoundRobin,
            targets: vec![
                make_target("anthropic,claude-sonnet-4-6", 10, 1),
                make_target("openai,gpt-4o", 20, 1),
            ],
            judge_model: None,
            sticky_limit: 1,
            max_retries: 3,
            enabled: true,
        }],
        profiles: vec![ProfileConfig {
            id: "fast-profile".into(),
            name: "fast-profile".into(),
            description: Some("Fast coding profile".into()),
            agent_kind: Some("claude-code".into()),
            default_model: Some("groq,llama-3.3-70b-versatile".into()),
            scenario_overrides: None,
            env_overrides: Default::default(),
            rule_ids: vec![],
        }],
        ..Default::default()
    }
}

#[test]
fn full_routing_precedence_chain_verified_end_to_end() {
    let engine = RoutingEngine::default();
    let cfg = build_full_config();

    // Level 1: <CCR-SUBAGENT-MODEL> beats rules, combos, explicit targets, and ALL scenarios!
    let d1 = engine.route(
        &RouteInput {
            model: "coding-combo".into(),
            prompt_preview:
                "FORCE_RULE <CCR-SUBAGENT-MODEL>deepseek,deepseek-chat</CCR-SUBAGENT-MODEL>".into(),
            is_web_search: true,
            has_images: true,
            estimated_tokens: 100_000,
            has_thinking: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d1.scenario, "subagent");
    assert_eq!(d1.candidates[0].provider_id, "deepseek");
    assert_eq!(d1.candidates[0].model, "deepseek-chat");

    // Also supports <UR-SUBAGENT-MODEL>
    assert_eq!(
        extract_subagent_model_tag("sys <UR-SUBAGENT-MODEL>openai/o3(high)</UR-SUBAGENT-MODEL>"),
        Some("openai/o3(high)".to_string())
    );

    // Level 4: Rule beats combo, explicit provider,model, and scenarios!
    let d_rule = engine.route(
        &RouteInput {
            model: "coding-combo".into(),
            prompt_preview: "please FORCE_RULE now".into(),
            is_web_search: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_rule.scenario, "rule");
    assert_eq!(d_rule.matched_rule.as_deref(), Some("Refactor to DeepSeek"));
    assert_eq!(d_rule.candidates[0].model, "deepseek-r1");
    assert_eq!(d_rule.candidates[1].model, "claude-sonnet-4-6");
    assert_eq!(d_rule.rewrites.len(), 1);

    // Level 5: Named Combo beats scenarios (and simulate does NOT advance RR cursor!)
    let sim1 = engine.simulate(
        &RouteInput {
            model: "coding-combo".into(),
            ..Default::default()
        },
        &cfg,
    );
    let sim2 = engine.simulate(
        &RouteInput {
            model: "combo:coding-combo".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(sim1.scenario, "combo");
    assert_eq!(sim1.combo_name.as_deref(), Some("coding-combo"));
    assert_eq!(sim1.candidates[0].model, "claude-sonnet-4-6");
    assert_eq!(sim2.candidates[0].model, "claude-sonnet-4-6"); // simulator had zero side effects!

    let live1 = engine.route(
        &RouteInput {
            model: "coding-combo".into(),
            ..Default::default()
        },
        &cfg,
    );
    let live2 = engine.route(
        &RouteInput {
            model: "coding-combo".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(live1.candidates[0].model, "claude-sonnet-4-6");
    assert_eq!(live2.candidates[0].model, "gpt-4o");

    // Level 6: Explicit `provider,model(high)` beats all CCR scenarios and preserves ThinkingDirective!
    let d_explicit = engine.route(
        &RouteInput {
            model: "openai,o3(xhigh)".into(),
            is_web_search: true,
            has_images: true,
            estimated_tokens: 120_000,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_explicit.scenario, "explicit");
    assert_eq!(d_explicit.candidates[0].provider_id, "openai");
    assert_eq!(d_explicit.candidates[0].model, "o3");
    assert_eq!(
        d_explicit.thinking.as_ref().unwrap().level,
        ThinkingLevel::XHigh
    );
    assert_eq!(d_explicit.trace.thinking_level, Some(ThinkingLevel::XHigh));

    // Level 7a: webSearch beats image, longContext, think, background, default
    let d_ws = engine.route(
        &RouteInput {
            model: "claude-3-5-haiku".into(),
            is_web_search: true,
            has_images: true,
            estimated_tokens: 100_000,
            has_thinking: true,
            is_background: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_ws.scenario, "webSearch");
    assert_eq!(d_ws.candidates[0].model, "sonar-pro");

    // Level 7b: image beats longContext, think, background, default
    let d_img = engine.route(
        &RouteInput {
            model: "claude-3-5-haiku".into(),
            has_images: true,
            estimated_tokens: 100_000,
            has_thinking: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_img.scenario, "image");
    assert_eq!(d_img.candidates[0].model, "gpt-4o");

    // Level 7c: longContext beats think, background, default
    let d_lc = engine.route(
        &RouteInput {
            model: "claude-3-5-haiku".into(),
            estimated_tokens: 60_000,
            has_thinking: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_lc.scenario, "longContext");
    assert_eq!(d_lc.candidates[0].model, "gemini-2.5-pro");

    // Level 7d: think (via has_thinking OR `(high)` suffix) beats background & default
    let d_think = engine.route(
        &RouteInput {
            model: "claude-3-5-haiku(high)".into(),
            is_background: true,
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_think.scenario, "think");
    assert_eq!(d_think.candidates[0].model, "claude-opus-4-6");
    assert_eq!(
        d_think.thinking.as_ref().unwrap().level,
        ThinkingLevel::High
    );

    // Level 7e: background (via is_background OR haiku/mini/flash heuristic) beats default
    let d_bg = engine.route(
        &RouteInput {
            model: "claude-3-5-haiku-20241022".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_bg.scenario, "background");
    assert_eq!(d_bg.candidates[0].model, "llama-3.3-70b-versatile");

    // Level 7f: default scenario
    let d_def = engine.route(
        &RouteInput {
            model: "claude-sonnet-4-6".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_def.scenario, "default");
    assert_eq!(d_def.candidates[0].model, "claude-sonnet-4-6");

    // Profile scenario override (`fast-profile` sets default_model to groq)
    let d_prof = engine.route(
        &RouteInput {
            model: "claude-sonnet-4-6".into(),
            profile_name: Some("fast-profile".into()),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_prof.scenario, "default");
    assert_eq!(d_prof.candidates[0].provider_id, "groq");
    assert_eq!(d_prof.candidates[0].model, "llama-3.3-70b-versatile");

    // Level 8: Smart catalog auto-match when scenarios.default is not configured
    let mut minimal_cfg = UltimateConfig::default();
    minimal_cfg
        .providers
        .push(make_account("anth_only", "anthropic", 10));
    let d_cat = engine.route(
        &RouteInput {
            model: "claude-sonnet-4-6".into(),
            ..Default::default()
        },
        &minimal_cfg,
    );
    assert_eq!(d_cat.scenario, "catalog-auto");
    assert_eq!(d_cat.candidates[0].provider_id, "anthropic");
    assert_eq!(d_cat.candidates[0].account_id.as_deref(), Some("anth_only"));
}

#[test]
fn route_input_from_canonical_request_extracts_signals() {
    let req = CanonicalRequest {
        model: "claude-sonnet-4-6".into(),
        system: Some("<CCR-SUBAGENT-MODEL>openai/gpt-4o-mini</CCR-SUBAGENT-MODEL>".into()),
        messages: vec![CanonicalMessage {
            role: ur_core::CanonicalRole::User,
            content: vec![
                ContentPart::text("Find latest Rust news"),
                ContentPart::image_url("https://example.com/a.png", Some("low".into())),
            ],
            name: None,
            tool_call_id: None,
        }],
        tools: vec![CanonicalTool {
            name: "web_search".into(),
            description: Some("Search the web".into()),
            input_schema: json!({"type": "object"}),
            tool_type: Some("web_search_20250305".into()),
            cache_control: None,
        }],
        thinking: Some(ThinkingConfig {
            enabled: true,
            budget_tokens: Some(8_192),
            effort: Some("medium".into()),
        }),
        stream: true,
        ..Default::default()
    };

    let mut headers = HashMap::new();
    headers.insert("X-Session-Id".into(), "sess-999".into());

    let input = RouteInput::from_canonical_request(&req, WireFormat::AnthropicMessages, headers);
    assert!(input.has_images);
    assert!(input.has_tools);
    assert!(input.has_thinking);
    assert!(input.is_web_search);
    assert_eq!(
        input.subagent_model_tag.as_deref(),
        Some("openai/gpt-4o-mini")
    );
    assert_eq!(input.session_id.as_deref(), Some("sess-999"));
    assert!(input.estimated_tokens > 85);
}

#[test]
fn profile_bound_rules_precede_global_rules_and_slash_provider_syntax() {
    let engine = RoutingEngine::default();
    let mut cfg = build_full_config();

    // Add a profile-bound rule (lower priority=50) and a global rule (higher priority=1)
    cfg.rules.push(RoutingRule {
        id: "global_catch".into(),
        name: "Global Catch".into(),
        enabled: true,
        priority: 1,
        match_kind: RuleMatchKind::Condition,
        conditions: vec![RuleCondition {
            field: "prompt".into(),
            operator: RuleOperator::Contains,
            value: json!("PROFILE_TEST"),
            case_insensitive: false,
        }],
        model_prefix: None,
        script: None,
        target: "openai,gpt-4o".into(),
        fallback_targets: vec![],
        rewrite_ops: vec![],
    });
    cfg.rules.push(RoutingRule {
        id: "prof_rule".into(),
        name: "Profile Bound Rule".into(),
        enabled: true,
        priority: 50,
        match_kind: RuleMatchKind::Condition,
        conditions: vec![RuleCondition {
            field: "prompt".into(),
            operator: RuleOperator::Contains,
            value: json!("PROFILE_TEST"),
            case_insensitive: false,
        }],
        model_prefix: None,
        script: None,
        target: "gemini,gemini-2.5-pro".into(),
        fallback_targets: vec![],
        rewrite_ops: vec![],
    });
    cfg.profiles[0].rule_ids.push("prof_rule".into());

    // With profile set: Step 3 (profile-bound rule) beats Step 4 (global rule)!
    let d_prof = engine.route(
        &RouteInput {
            model: "claude-sonnet-4-6".into(),
            prompt_preview: "run PROFILE_TEST".into(),
            profile_name: Some("fast-profile".into()),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_prof.scenario, "profile-rule");
    assert_eq!(d_prof.matched_rule.as_deref(), Some("Profile Bound Rule"));
    assert_eq!(d_prof.candidates[0].model, "gemini-2.5-pro");

    // Without profile: Step 4 (global priority=1 rule) wins!
    let d_glob = engine.route(
        &RouteInput {
            model: "claude-sonnet-4-6".into(),
            prompt_preview: "run PROFILE_TEST".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_glob.scenario, "rule");
    assert_eq!(d_glob.matched_rule.as_deref(), Some("Global Catch"));
    assert_eq!(d_glob.candidates[0].model, "gpt-4o");

    // 9router / OmniRoute slash syntax `provider/model(16384)` preserves budget thinking directive
    let d_slash = engine.route(
        &RouteInput {
            model: "openai/o3(16384)".into(),
            ..Default::default()
        },
        &cfg,
    );
    assert_eq!(d_slash.scenario, "explicit");
    assert_eq!(d_slash.candidates[0].provider_id, "openai");
    assert_eq!(d_slash.candidates[0].model, "o3");
    assert_eq!(
        d_slash.thinking.as_ref().unwrap().level,
        ThinkingLevel::Budget(16_384)
    );
}

#[tokio::test]
async fn route_async_precedence_subagent_beats_custom_router_beats_rules() {
    if !std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }

    let dir = std::env::temp_dir().join(format!("ur_engine_js_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let script_path = dir.join("router.cjs");
    std::fs::write(
        &script_path,
        r#"module.exports = async () => "gemini,gemini-2.5-pro";"#,
    )
    .unwrap();

    let engine = RoutingEngine::default();
    let mut cfg = build_full_config();
    cfg.scenarios.custom_router_path = Some(script_path.to_string_lossy().into_owned());

    // Step 2 (CUSTOM_ROUTER_PATH) beats Step 4 (global rule FORCE_RULE)
    let d_js = engine
        .route_async(
            &RouteInput {
                model: "claude-sonnet-4-6".into(),
                prompt_preview: "please FORCE_RULE".into(),
                ..Default::default()
            },
            &cfg,
        )
        .await;
    assert_eq!(d_js.scenario, "custom-router");
    assert_eq!(d_js.candidates[0].model, "gemini-2.5-pro");

    // Step 1 (<CCR-SUBAGENT-MODEL>) still beats Step 2 (CUSTOM_ROUTER_PATH)!
    let d_sub = engine
        .route_async(
            &RouteInput {
                model: "claude-sonnet-4-6".into(),
                subagent_model_tag: Some("openai,gpt-4o".into()),
                prompt_preview: "please FORCE_RULE".into(),
                ..Default::default()
            },
            &cfg,
        )
        .await;
    assert_eq!(d_sub.scenario, "subagent");
    assert_eq!(d_sub.candidates[0].model, "gpt-4o");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repeated_regex_rules_respect_flags_and_reject_invalid_patterns() {
    let ctx = RouteContext {
        model: "Mel/auto".into(),
        ..Default::default()
    };
    let mut condition = RuleCondition {
        field: "model".into(),
        operator: RuleOperator::Regex,
        value: json!("^mel/"),
        case_insensitive: true,
    };
    for insensitive in [true, false, true, false] {
        condition.case_insensitive = insensitive;
        assert_eq!(evaluate_condition(&condition, &ctx), insensitive);
    }
    condition.value = json!("[");
    assert!(!evaluate_condition(&condition, &ctx));
    for n in 0..40 {
        condition.value = json!(format!("^Mel/(auto|{n})$"));
        assert!(evaluate_condition(&condition, &ctx));
    }
    condition.value = json!("^mel/");
    assert!(!evaluate_condition(&condition, &ctx));
}
