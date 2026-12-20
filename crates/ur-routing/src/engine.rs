//! Unified [`RoutingEngine`] implementing complete `claude-code-router` + `9router` + `OmniRoute`
//! routing precedence, profile overrides, live route simulation, and catalog auto-matching.
//!
//! ## Routing Precedence
//! 1. Explicit `<CCR-SUBAGENT-MODEL>` / `<UR-SUBAGENT-MODEL>` tag (when `subagent_tag_enabled`)
//! 2. External `CUSTOM_ROUTER_PATH` JS router (in [`RoutingEngine::route_async`] only; fail-open)
//! 3. Active Profile's bound rules & scenario overrides (`profile_name` or `active_profile_id`)
//! 4. Global composable `Router.rules[]` (sorted by ascending `priority`)
//! 5. Named Combo match (`combo.name`, `combo:<name>`, or `auto`)
//! 6. Direct explicit `provider,model` (CCR) or `provider/model` (9router/OmniRoute) target
//! 7. CCR automatic scenarios: `webSearch` > `image` > `longContext` > `think` > `background` > `default`
//! 8. Smart catalog auto-match fallback via [`ProviderRegistry::global`]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use ur_core::{
    CanonicalRequest, ComboConfig, ComboStrategy, ProfileConfig, ProviderAccountConfig,
    ResilienceConfig, RewriteOp, RouteTrace, RoutingRule, ScenarioRoutingConfig, ThinkingDirective,
    UltimateConfig, WireFormat, estimate_canonical_request_tokens, new_request_id,
    parse_model_spec_with_providers,
};
use ur_providers::ProviderRegistry;

use crate::accounts::{AccountSelectionPolicy, AccountSelector, account_supports_model};
use crate::combos::{ComboContext, ComboResolver, ExecutionMode, ResolvedCandidate, fnv1a_64};
use crate::resilience::{ResilienceTracker, providers_match};
use crate::rules::{RouteContext, evaluate_custom_router_js, evaluate_rules};

fn default_client_format() -> WireFormat {
    WireFormat::OpenAiChat
}

/// Request metadata provided to [`RoutingEngine`] to compute a [`RouteDecision`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteInput {
    pub model: String,
    #[serde(default = "default_client_format")]
    pub client_format: WireFormat,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub has_images: bool,
    #[serde(default)]
    pub has_tools: bool,
    #[serde(default)]
    pub has_thinking: bool,
    #[serde(default)]
    pub is_web_search: bool,
    #[serde(default)]
    pub is_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_model_tag: Option<String>,
    #[serde(default)]
    pub prompt_preview: String,
    #[serde(default)]
    pub system_preview: String,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

impl Default for RouteInput {
    fn default() -> Self {
        Self {
            model: String::new(),
            client_format: WireFormat::OpenAiChat,
            estimated_tokens: 0,
            has_images: false,
            has_tools: false,
            has_thinking: false,
            is_web_search: false,
            is_background: false,
            subagent_model_tag: None,
            prompt_preview: String::new(),
            system_preview: String::new(),
            message_count: 0,
            tool_count: 0,
            stream: false,
            profile_name: None,
            session_id: None,
            headers: HashMap::new(),
        }
    }
}

impl RouteInput {
    /// Construct a [`RouteInput`] directly from a [`CanonicalRequest`], wire format, and HTTP headers.
    pub fn from_canonical_request(
        req: &CanonicalRequest,
        client_format: WireFormat,
        headers: HashMap<String, String>,
    ) -> Self {
        let estimated_tokens = estimate_canonical_request_tokens(req);
        let system_preview = req.combined_system_text().unwrap_or_default();
        let prompt_preview = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ur_core::CanonicalRole::User)
            .map(|m| m.text_content())
            .unwrap_or_default();

        let subagent_model_tag = extract_subagent_model_tag(&system_preview)
            .or_else(|| extract_subagent_model_tag(&prompt_preview));

        let is_web_search = req.tools.iter().any(|t| {
            let name_l = t.name.to_ascii_lowercase();
            let type_l = t.tool_type.as_deref().unwrap_or("").to_ascii_lowercase();
            name_l.contains("web_search")
                || name_l == "websearch"
                || type_l.contains("web_search")
                || type_l.contains("google_search")
        });

        let session_id = headers
            .iter()
            .find(|(k, _)| {
                k.eq_ignore_ascii_case("x-session-id")
                    || k.eq_ignore_ascii_case("x-ur-session")
                    || k.eq_ignore_ascii_case("x-conversation-id")
            })
            .map(|(_, v)| v.clone())
            .or_else(|| req.user.clone());

        let profile_name = headers
            .iter()
            .find(|(k, _)| {
                k.eq_ignore_ascii_case("x-ur-profile") || k.eq_ignore_ascii_case("x-profile")
            })
            .map(|(_, v)| v.clone());

        Self {
            model: req.model.clone(),
            client_format,
            estimated_tokens,
            has_images: req.has_images(),
            has_tools: !req.tools.is_empty(),
            has_thinking: req.is_thinking_enabled(),
            is_web_search,
            is_background: false,
            subagent_model_tag,
            prompt_preview,
            system_preview,
            message_count: req.messages.len(),
            tool_count: req.tools.len(),
            stream: req.stream,
            profile_name,
            session_id,
            headers,
        }
    }
}

/// Complete routing output returned by [`RoutingEngine::route`], [`RoutingEngine::route_async`],
/// and [`RoutingEngine::simulate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteDecision {
    pub execution_mode: ExecutionMode,
    pub candidates: Vec<ResolvedCandidate>,
    pub scenario: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combo_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingDirective>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewrites: Vec<RewriteOp>,
    pub trace: RouteTrace,
}

/// Extract an explicit `<CCR-SUBAGENT-MODEL>...</CCR-SUBAGENT-MODEL>` or
/// `<UR-SUBAGENT-MODEL>...</UR-SUBAGENT-MODEL>` tag from prompt or system text.
pub fn extract_subagent_model_tag(text: &str) -> Option<String> {
    for (open, close) in [
        ("<CCR-SUBAGENT-MODEL>", "</CCR-SUBAGENT-MODEL>"),
        ("<UR-SUBAGENT-MODEL>", "</UR-SUBAGENT-MODEL>"),
    ] {
        if let Some(start) = text.find(open) {
            let after_open = &text[start + open.len()..];
            if let Some(end) = after_open.find(close) {
                let value = after_open[..end].trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Thread-safe unified routing orchestrator combining resilience, multi-account rotation,
/// declarative/script rules, all 22 combo strategies, CCR scenarios, and catalog auto-matching.
#[derive(Debug)]
pub struct RoutingEngine {
    resilience: Arc<ResilienceTracker>,
    accounts: Arc<AccountSelector>,
    combos: Arc<ComboResolver>,
    account_policy: RwLock<AccountSelectionPolicy>,
}

impl Default for RoutingEngine {
    fn default() -> Self {
        Self::new(ResilienceConfig::default())
    }
}

impl RoutingEngine {
    /// Construct a new `RoutingEngine` with the given `ResilienceConfig`.
    pub fn new(resilience_config: ResilienceConfig) -> Self {
        Self {
            resilience: Arc::new(ResilienceTracker::new(resilience_config)),
            accounts: Arc::new(AccountSelector::new()),
            combos: Arc::new(ComboResolver::new()),
            account_policy: RwLock::new(AccountSelectionPolicy::FillFirst),
        }
    }

    /// Construct a `RoutingEngine` from externally shared sub-components.
    pub fn with_components(
        resilience: Arc<ResilienceTracker>,
        accounts: Arc<AccountSelector>,
        combos: Arc<ComboResolver>,
    ) -> Self {
        Self {
            resilience,
            accounts,
            combos,
            account_policy: RwLock::new(AccountSelectionPolicy::FillFirst),
        }
    }

    /// Shared handle to the 3-layer [`ResilienceTracker`].
    pub fn resilience(&self) -> &Arc<ResilienceTracker> {
        &self.resilience
    }

    /// Shared handle to the multi-account [`AccountSelector`].
    pub fn accounts(&self) -> &Arc<AccountSelector> {
        &self.accounts
    }

    /// Shared handle to the 22-strategy [`ComboResolver`].
    pub fn combos(&self) -> &Arc<ComboResolver> {
        &self.combos
    }

    /// Configure the default multi-account selection policy used for direct/scenario routes.
    pub fn set_account_policy(&self, policy: AccountSelectionPolicy) {
        *self.account_policy.write() = policy;
    }

    /// Current default multi-account selection policy.
    pub fn account_policy(&self) -> AccountSelectionPolicy {
        *self.account_policy.read()
    }

    /// Record a successful upstream execution, updating resilience and optional combo LKGP state.
    #[allow(clippy::too_many_arguments)]
    pub fn record_success(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        latency_ms: u64,
        tokens: u64,
        cost_usd: f64,
        combo_id: Option<&str>,
    ) {
        self.resilience.record_success(
            provider_id,
            account_id,
            model,
            latency_ms,
            tokens,
            cost_usd,
        );
        if let Some(cid) = combo_id {
            let aid = if account_id.is_empty() {
                None
            } else {
                Some(account_id)
            };
            self.combos
                .record_combo_success(cid, provider_id, aid, model);
        }
    }

    /// Record an upstream failure into the 3-layer resilience engine.
    pub fn record_failure(
        &self,
        provider_id: &str,
        account_id: &str,
        model: &str,
        status_code: Option<u16>,
        retry_after_secs: Option<u64>,
        error_msg: &str,
    ) {
        self.resilience.record_failure(
            provider_id,
            account_id,
            model,
            status_code,
            retry_after_secs,
            error_msg,
        );
    }

    /// Synchronous routing decision (skips external Node.js `CUSTOM_ROUTER_PATH` process).
    pub fn route(&self, input: &RouteInput, config: &UltimateConfig) -> RouteDecision {
        self.route_internal(input, config, None, false)
    }

    /// Full asynchronous routing decision including optional `CUSTOM_ROUTER_PATH` JS router hook.
    pub async fn route_async(&self, input: &RouteInput, config: &UltimateConfig) -> RouteDecision {
        let active_profile = resolve_active_profile(input, config);
        let effective_scenarios = merge_scenarios(&config.scenarios, active_profile);

        // Step 1 check: subagent tag has higher precedence than CUSTOM_ROUTER_PATH.
        if effective_scenarios.subagent_tag_enabled && extract_input_subagent_tag(input).is_some() {
            return self.route_internal(input, config, None, false);
        }

        // Step 2: Optional external CUSTOM_ROUTER_PATH JS script (fail-open).
        let custom_target = if let Some(path_str) = effective_scenarios
            .custom_router_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let extra_providers: Vec<&str> = config
                .providers
                .iter()
                .map(|p| p.provider_id.as_str())
                .collect();
            let parsed = parse_model_spec_with_providers(&input.model, &extra_providers);
            let detected = detect_scenario_name(
                input,
                &parsed.model,
                parsed.thinking.as_ref(),
                &effective_scenarios,
            );
            let rule_ctx = build_route_context(input, &detected);
            evaluate_custom_router_js(Path::new(path_str), &rule_ctx).await
        } else {
            None
        };

        self.route_internal(input, config, custom_target.as_deref(), false)
    }

    /// Side-effect-free simulation for the Desktop/Web Live Route Simulator.
    ///
    /// Performs ZERO mutations to sticky round-robin counters, combo RR cursors, or session affinity.
    pub fn simulate(&self, input: &RouteInput, config: &UltimateConfig) -> RouteDecision {
        self.route_internal(input, config, None, true)
    }

    fn route_internal(
        &self,
        input: &RouteInput,
        config: &UltimateConfig,
        custom_router_target: Option<&str>,
        simulate: bool,
    ) -> RouteDecision {
        let active_profile = resolve_active_profile(input, config);
        let effective_scenarios = merge_scenarios(&config.scenarios, active_profile);
        let extra_providers: Vec<&str> = config
            .providers
            .iter()
            .map(|p| p.provider_id.as_str())
            .collect();
        let input_parsed = parse_model_spec_with_providers(&input.model, &extra_providers);
        let detected_scenario = detect_scenario_name(
            input,
            &input_parsed.model,
            input_parsed.thinking.as_ref(),
            &effective_scenarios,
        );
        let rule_ctx = build_route_context(input, &detected_scenario);
        let combo_ctx = build_combo_context(
            input,
            effective_scenarios.long_context_threshold,
            input_parsed.thinking.clone(),
            simulate,
        );

        // ── Precedence 1: Explicit <CCR-SUBAGENT-MODEL> / <UR-SUBAGENT-MODEL> tag ──
        if effective_scenarios.subagent_tag_enabled
            && let Some(tag_target) = extract_input_subagent_tag(input)
        {
            let resolved = self.resolve_target_spec(
                &tag_target,
                config,
                &extra_providers,
                &combo_ctx,
                input_parsed.thinking.clone(),
                "subagent-tag",
                simulate,
            );
            return build_decision(
                input,
                resolved,
                "subagent".to_string(),
                None,
                None,
                Vec::new(),
            );
        }

        // ── Precedence 2: External CUSTOM_ROUTER_PATH JS script result ──
        if let Some(custom_target) = custom_router_target {
            let resolved = self.resolve_target_spec(
                custom_target,
                config,
                &extra_providers,
                &combo_ctx,
                input_parsed.thinking.clone(),
                "custom-router-js",
                simulate,
            );
            return build_decision(
                input,
                resolved,
                "custom-router".to_string(),
                None,
                None,
                Vec::new(),
            );
        }

        // ── Precedence 3: Active Profile's bound rules ──
        if let Some(profile) = active_profile
            && !profile.rule_ids.is_empty()
        {
            let profile_rules: Vec<RoutingRule> = config
                .rules
                .iter()
                .filter(|r| profile.rule_ids.iter().any(|id| id == &r.id))
                .cloned()
                .collect();
            if let Some(matched) = evaluate_rules(&profile_rules, &rule_ctx) {
                let resolved = self.resolve_rule_match(
                    &matched.target,
                    &matched.fallback_targets,
                    config,
                    &extra_providers,
                    &combo_ctx,
                    input_parsed.thinking.clone(),
                    &format!("profile rule '{}'", matched.rule_name),
                    simulate,
                );
                return build_decision(
                    input,
                    resolved,
                    "profile-rule".to_string(),
                    Some((matched.rule_id, matched.rule_name)),
                    None,
                    matched.rewrite_ops,
                );
            }
        }

        // ── Precedence 4: Global composable Router.rules[] (priority-sorted) ──
        if let Some(matched) = evaluate_rules(&config.rules, &rule_ctx) {
            let resolved = self.resolve_rule_match(
                &matched.target,
                &matched.fallback_targets,
                config,
                &extra_providers,
                &combo_ctx,
                input_parsed.thinking.clone(),
                &format!("rule '{}'", matched.rule_name),
                simulate,
            );
            return build_decision(
                input,
                resolved,
                "rule".to_string(),
                Some((matched.rule_id, matched.rule_name)),
                None,
                matched.rewrite_ops,
            );
        }

        // ── Precedence 5: Named Combo match (model == combo.name, combo:<name>, or auto) ──
        if let Some(combo) = find_matching_combo(&input.model, &config.combos) {
            let resolution = self.combos.resolve(
                combo,
                &config.providers,
                &self.resilience,
                &self.accounts,
                &combo_ctx,
            );
            let thinking = resolution
                .candidates
                .first()
                .and_then(|c| c.thinking.clone())
                .or_else(|| input_parsed.thinking.clone());
            let resolved = ResolvedTarget {
                execution_mode: resolution.execution_mode,
                candidates: resolution.candidates,
                combo_id: Some(combo.id.clone()),
                combo_name: Some(combo.name.clone()),
                combo_strategy: Some(resolution.strategy),
                thinking,
            };
            return build_decision(input, resolved, "combo".to_string(), None, None, Vec::new());
        }

        // ── Precedence 6: Direct explicit `provider,model` or `provider/model` target ──
        if let Some(provider_id) = input_parsed.provider.as_deref()
            && !provider_id.eq_ignore_ascii_case("combo")
        {
            let candidates = self.resolve_provider_model_candidates(
                provider_id,
                &input_parsed.model,
                input_parsed.thinking.clone(),
                &config.providers,
                input.estimated_tokens,
                "explicit provider,model target",
                simulate,
            );
            let resolved = ResolvedTarget {
                execution_mode: ExecutionMode::Single,
                candidates,
                combo_id: None,
                combo_name: None,
                combo_strategy: None,
                thinking: input_parsed.thinking,
            };
            return build_decision(
                input,
                resolved,
                "explicit".to_string(),
                None,
                None,
                Vec::new(),
            );
        }

        // ── Precedence 7: CCR Scenario Detection & Routing ──
        // Exact order: webSearch > image > longContext > think > background > default
        if let Some((scenario_name, target_spec)) = select_configured_scenario(
            input,
            &input_parsed.model,
            input_parsed.thinking.as_ref(),
            &effective_scenarios,
        ) {
            let resolved = self.resolve_target_spec(
                target_spec,
                config,
                &extra_providers,
                &combo_ctx,
                input_parsed.thinking.clone(),
                &format!("scenario:{scenario_name}"),
                simulate,
            );
            return build_decision(
                input,
                resolved,
                scenario_name.to_string(),
                None,
                None,
                Vec::new(),
            );
        }

        // ── Precedence 8: Smart catalog auto-match fallback ──
        let candidates = self.resolve_catalog_auto_match(
            &input_parsed.model,
            input_parsed.thinking.clone(),
            &config.providers,
            input.estimated_tokens,
            simulate,
        );
        let resolved = ResolvedTarget {
            execution_mode: ExecutionMode::Single,
            candidates,
            combo_id: None,
            combo_name: None,
            combo_strategy: None,
            thinking: input_parsed.thinking,
        };
        build_decision(
            input,
            resolved,
            "catalog-auto".to_string(),
            None,
            None,
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_rule_match(
        &self,
        primary_target: &str,
        fallback_targets: &[String],
        config: &UltimateConfig,
        extra_providers: &[&str],
        combo_ctx: &ComboContext,
        inherited_thinking: Option<ThinkingDirective>,
        reason: &str,
        simulate: bool,
    ) -> ResolvedTarget {
        let mut primary = self.resolve_target_spec(
            primary_target,
            config,
            extra_providers,
            combo_ctx,
            inherited_thinking.clone(),
            reason,
            simulate,
        );

        for fb in fallback_targets {
            let fb_res = self.resolve_target_spec(
                fb,
                config,
                extra_providers,
                combo_ctx,
                inherited_thinking.clone(),
                "rule fallback target",
                simulate,
            );
            for cand in fb_res.candidates {
                let duplicate = primary.candidates.iter().any(|existing| {
                    existing.provider_id == cand.provider_id
                        && existing.account_id == cand.account_id
                        && existing.model == cand.model
                });
                if !duplicate {
                    primary.candidates.push(cand);
                }
            }
        }

        primary
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_target_spec(
        &self,
        raw_target: &str,
        config: &UltimateConfig,
        extra_providers: &[&str],
        combo_ctx: &ComboContext,
        inherited_thinking: Option<ThinkingDirective>,
        reason: &str,
        simulate: bool,
    ) -> ResolvedTarget {
        let trimmed = raw_target.trim();

        // Check if target references a named Combo (e.g. `my-combo`, `combo:my-combo`, `my-combo(high)`).
        if let Some(combo) = find_matching_combo(trimmed, &config.combos) {
            let parsed_combo = parse_model_spec_with_providers(trimmed, extra_providers);
            let mut ctx = combo_ctx.clone();
            if parsed_combo.thinking.is_some() {
                ctx.requested_thinking = parsed_combo.thinking;
            } else if ctx.requested_thinking.is_none() {
                ctx.requested_thinking = inherited_thinking.clone();
            }

            let resolution = self.combos.resolve(
                combo,
                &config.providers,
                &self.resilience,
                &self.accounts,
                &ctx,
            );
            let thinking = resolution
                .candidates
                .first()
                .and_then(|c| c.thinking.clone())
                .or(ctx.requested_thinking);
            return ResolvedTarget {
                execution_mode: resolution.execution_mode,
                candidates: resolution.candidates,
                combo_id: Some(combo.id.clone()),
                combo_name: Some(combo.name.clone()),
                combo_strategy: Some(resolution.strategy),
                thinking,
            };
        }

        let parsed = parse_model_spec_with_providers(trimmed, extra_providers);
        let thinking = parsed.thinking.or(inherited_thinking);

        if let Some(provider_id) = parsed.provider {
            let candidates = self.resolve_provider_model_candidates(
                &provider_id,
                &parsed.model,
                thinking.clone(),
                &config.providers,
                combo_ctx.estimated_tokens,
                reason,
                simulate,
            );
            ResolvedTarget {
                execution_mode: ExecutionMode::Single,
                candidates,
                combo_id: None,
                combo_name: None,
                combo_strategy: None,
                thinking,
            }
        } else {
            let candidates = self.resolve_catalog_auto_match(
                &parsed.model,
                thinking.clone(),
                &config.providers,
                combo_ctx.estimated_tokens,
                simulate,
            );
            ResolvedTarget {
                execution_mode: ExecutionMode::Single,
                candidates,
                combo_id: None,
                combo_name: None,
                combo_strategy: None,
                thinking,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_provider_model_candidates(
        &self,
        provider_id: &str,
        model: &str,
        thinking: Option<ThinkingDirective>,
        accounts: &[ProviderAccountConfig],
        estimated_tokens: u64,
        reason: &str,
        simulate: bool,
    ) -> Vec<ResolvedCandidate> {
        let policy = self.account_policy();
        let has_accounts_for_provider = accounts
            .iter()
            .any(|a| providers_match(&a.provider_id, provider_id));

        if has_accounts_for_provider {
            let selected = self.accounts.select_accounts(
                provider_id,
                model,
                accounts,
                &self.resilience,
                policy,
                estimated_tokens,
                simulate,
            );
            let total = selected.len();
            selected
                .into_iter()
                .enumerate()
                .map(|(i, acc)| ResolvedCandidate {
                    provider_id: acc.provider_id,
                    account_id: Some(acc.id),
                    model: model.to_string(),
                    thinking: thinking.clone(),
                    score: (total - i) as f64 * 100.0,
                    reason: if i == 0 {
                        reason.to_string()
                    } else {
                        format!("{reason} (account failover #{i})")
                    },
                })
                .collect()
        } else if self.resilience.is_available(provider_id, "", model) {
            vec![ResolvedCandidate {
                provider_id: provider_id.to_string(),
                account_id: None,
                model: model.to_string(),
                thinking,
                score: 100.0,
                reason: reason.to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn resolve_catalog_auto_match(
        &self,
        model: &str,
        thinking: Option<ThinkingDirective>,
        accounts: &[ProviderAccountConfig],
        estimated_tokens: u64,
        simulate: bool,
    ) -> Vec<ResolvedCandidate> {
        let policy = self.account_policy();
        let mut matched_providers: Vec<String> = Vec::new();

        // 1. Configured enabled accounts whose explicit `models` list matches `model`.
        for acc in accounts
            .iter()
            .filter(|a| a.enabled && !a.models.is_empty())
        {
            if account_supports_model(acc, model)
                && !matched_providers
                    .iter()
                    .any(|p| providers_match(p, &acc.provider_id))
            {
                matched_providers.push(acc.provider_id.clone());
            }
        }

        // 2. Global provider catalog match intersected with configured enabled accounts.
        let catalog_specs = ProviderRegistry::global().find_providers_for_model(model);
        for spec in &catalog_specs {
            if accounts
                .iter()
                .any(|a| a.enabled && providers_match(&a.provider_id, &spec.id))
                && !matched_providers
                    .iter()
                    .any(|p| providers_match(p, &spec.id))
            {
                matched_providers.push(spec.id.clone());
            }
        }

        // 3. Well-known model-family prefix heuristic intersected with configured enabled accounts.
        if let Some(family_provider) = infer_family_provider_id(model)
            && accounts
                .iter()
                .any(|a| a.enabled && providers_match(&a.provider_id, family_provider))
            && !matched_providers
                .iter()
                .any(|p| providers_match(p, family_provider))
        {
            matched_providers.push(family_provider.to_string());
        }

        let mut candidates = Vec::new();
        for (p_idx, pid) in matched_providers.iter().enumerate() {
            let selected = self.accounts.select_accounts(
                pid,
                model,
                accounts,
                &self.resilience,
                policy,
                estimated_tokens,
                simulate,
            );
            for (a_idx, acc) in selected.into_iter().enumerate() {
                candidates.push(ResolvedCandidate {
                    provider_id: acc.provider_id,
                    account_id: Some(acc.id),
                    model: model.to_string(),
                    thinking: thinking.clone(),
                    score: 100.0 - (p_idx as f64 * 10.0) - (a_idx as f64),
                    reason: format!("catalog auto-match ({pid})"),
                });
            }
        }

        // 4. If no configured accounts matched, fall back to the top built-in catalog provider.
        if candidates.is_empty()
            && let Some(first_spec) = catalog_specs.first()
            && self.resilience.is_available(&first_spec.id, "", model)
        {
            candidates.push(ResolvedCandidate {
                provider_id: first_spec.id.clone(),
                account_id: None,
                model: model.to_string(),
                thinking,
                score: 50.0,
                reason: format!("catalog fallback ({})", first_spec.id),
            });
        }

        candidates
    }
}

struct ResolvedTarget {
    execution_mode: ExecutionMode,
    candidates: Vec<ResolvedCandidate>,
    combo_id: Option<String>,
    combo_name: Option<String>,
    combo_strategy: Option<ComboStrategy>,
    thinking: Option<ThinkingDirective>,
}

fn build_decision(
    input: &RouteInput,
    resolved: ResolvedTarget,
    scenario: String,
    matched_rule: Option<(String, String)>,
    override_combo_name: Option<String>,
    rewrites: Vec<RewriteOp>,
) -> RouteDecision {
    let primary = resolved.candidates.first();
    let resolved_provider = primary.map(|c| c.provider_id.clone()).unwrap_or_default();
    let resolved_account_id = primary.and_then(|c| c.account_id.clone());
    let resolved_model = primary
        .map(|c| c.model.clone())
        .unwrap_or_else(|| input.model.clone());

    let combo_name = override_combo_name.or(resolved.combo_name);
    let (matched_rule_id, matched_rule_name) = match matched_rule {
        Some((id, name)) => (Some(id), Some(name)),
        None => (None, None),
    };

    let trace = RouteTrace {
        request_id: new_request_id(),
        requested_model: input.model.clone(),
        resolved_provider,
        resolved_account_id,
        resolved_model,
        matched_scenario: Some(scenario.clone()),
        matched_rule_id,
        matched_rule_name: matched_rule_name.clone(),
        matched_combo_id: resolved.combo_id,
        combo_strategy: resolved.combo_strategy,
        thinking_level: resolved.thinking.as_ref().map(|t| t.level),
        estimated_input_tokens: input.estimated_tokens,
        attempts: Vec::new(),
        token_saver_applied: false,
        tokens_saved: 0,
        timestamp: Utc::now(),
    };

    RouteDecision {
        execution_mode: resolved.execution_mode,
        candidates: resolved.candidates,
        scenario,
        matched_rule: matched_rule_name,
        combo_name,
        thinking: resolved.thinking,
        rewrites,
        trace,
    }
}

fn resolve_active_profile<'a>(
    input: &RouteInput,
    config: &'a UltimateConfig,
) -> Option<&'a ProfileConfig> {
    if let Some(pname) = input
        .profile_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return config
            .profiles
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(pname) || p.name.eq_ignore_ascii_case(pname));
    }
    if let Some(active_id) = config
        .active_profile_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return config.profiles.iter().find(|p| {
            p.id.eq_ignore_ascii_case(active_id) || p.name.eq_ignore_ascii_case(active_id)
        });
    }
    None
}

fn merge_scenarios(
    base: &ScenarioRoutingConfig,
    profile: Option<&ProfileConfig>,
) -> ScenarioRoutingConfig {
    let mut merged = base.clone();
    let Some(prof) = profile else {
        return merged;
    };

    if let Some(ov) = &prof.scenario_overrides {
        if ov.default.is_some() {
            merged.default = ov.default.clone();
        }
        if ov.background.is_some() {
            merged.background = ov.background.clone();
        }
        if ov.think.is_some() {
            merged.think = ov.think.clone();
        }
        if ov.long_context.is_some() {
            merged.long_context = ov.long_context.clone();
        }
        if ov.long_context_threshold > 0 {
            merged.long_context_threshold = ov.long_context_threshold;
        }
        if ov.web_search.is_some() {
            merged.web_search = ov.web_search.clone();
        }
        if ov.image.is_some() {
            merged.image = ov.image.clone();
        }
        merged.subagent_tag_enabled = ov.subagent_tag_enabled;
        if ov.custom_router_path.is_some() {
            merged.custom_router_path = ov.custom_router_path.clone();
        }
    }

    // Profile's `default_model` applies when scenario_overrides did not already override `default`.
    if prof
        .scenario_overrides
        .as_ref()
        .and_then(|o| o.default.as_ref())
        .is_none()
        && let Some(dm) = &prof.default_model
        && !dm.trim().is_empty()
    {
        merged.default = Some(dm.clone());
    }

    merged
}

fn extract_input_subagent_tag(input: &RouteInput) -> Option<String> {
    if let Some(tag) = input
        .subagent_model_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Support both raw `"anthropic,claude-haiku-4-5"` and wrapped `"<CCR-SUBAGENT-MODEL>...</CCR-SUBAGENT-MODEL>"`.
        return Some(extract_subagent_model_tag(tag).unwrap_or_else(|| tag.to_string()));
    }
    extract_subagent_model_tag(&input.system_preview)
        .or_else(|| extract_subagent_model_tag(&input.prompt_preview))
}

fn find_matching_combo<'a>(model_spec: &str, combos: &'a [ComboConfig]) -> Option<&'a ComboConfig> {
    let parsed = parse_model_spec_with_providers(model_spec, &[]);
    let candidate_name = if let Some(p) = parsed.provider.as_deref()
        && p.eq_ignore_ascii_case("combo")
    {
        parsed.model.as_str()
    } else if parsed.provider.is_none() {
        parsed
            .model
            .strip_prefix("combo:")
            .or_else(|| parsed.model.strip_prefix("COMBO:"))
            .unwrap_or(&parsed.model)
    } else {
        return None;
    };

    let needle = candidate_name.trim();
    if needle.is_empty() {
        return None;
    }

    if let Some(found) = combos.iter().find(|c| {
        c.enabled && (c.name.eq_ignore_ascii_case(needle) || c.id.eq_ignore_ascii_case(needle))
    }) {
        return Some(found);
    }

    if needle.eq_ignore_ascii_case("auto") {
        return combos
            .iter()
            .find(|c| c.enabled && c.strategy == ComboStrategy::Auto);
    }

    None
}

fn is_background_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.contains("haiku") || lower.contains("mini") || lower.contains("flash")
}

fn detect_scenario_name(
    input: &RouteInput,
    clean_model: &str,
    parsed_thinking: Option<&ThinkingDirective>,
    scenarios: &ScenarioRoutingConfig,
) -> String {
    let thinking_requested = input.has_thinking || parsed_thinking.is_some_and(|t| t.enabled);

    if input.is_web_search {
        "webSearch".to_string()
    } else if input.has_images {
        "image".to_string()
    } else if input.estimated_tokens >= scenarios.long_context_threshold {
        "longContext".to_string()
    } else if thinking_requested {
        "think".to_string()
    } else if input.is_background || is_background_model(clean_model) {
        "background".to_string()
    } else {
        "default".to_string()
    }
}

fn select_configured_scenario<'a>(
    input: &RouteInput,
    clean_model: &str,
    parsed_thinking: Option<&ThinkingDirective>,
    scenarios: &'a ScenarioRoutingConfig,
) -> Option<(&'static str, &'a str)> {
    let non_empty = |opt: &'a Option<String>| -> Option<&'a str> {
        opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
    };
    let thinking_requested = input.has_thinking || parsed_thinking.is_some_and(|t| t.enabled);

    if input.is_web_search
        && let Some(target) = non_empty(&scenarios.web_search)
    {
        return Some(("webSearch", target));
    }
    if input.has_images
        && let Some(target) = non_empty(&scenarios.image)
    {
        return Some(("image", target));
    }
    if input.estimated_tokens >= scenarios.long_context_threshold
        && let Some(target) = non_empty(&scenarios.long_context)
    {
        return Some(("longContext", target));
    }
    if thinking_requested && let Some(target) = non_empty(&scenarios.think) {
        return Some(("think", target));
    }
    if (input.is_background || is_background_model(clean_model))
        && let Some(target) = non_empty(&scenarios.background)
    {
        return Some(("background", target));
    }
    if let Some(target) = non_empty(&scenarios.default) {
        return Some(("default", target));
    }
    None
}

fn build_route_context(input: &RouteInput, scenario: &str) -> RouteContext {
    RouteContext {
        model: input.model.clone(),
        scenario: scenario.to_string(),
        estimated_tokens: input.estimated_tokens,
        system: input.system_preview.clone(),
        prompt: input.prompt_preview.clone(),
        last_message: input.prompt_preview.clone(),
        has_images: input.has_images,
        has_tools: input.has_tools,
        has_thinking: input.has_thinking,
        is_web_search: input.is_web_search,
        is_background: input.is_background,
        tool_count: input.tool_count,
        message_count: input.message_count,
        stream: input.stream,
        profile: input.profile_name.clone(),
        client_format: input.client_format.as_str().to_string(),
        session_id: input.session_id.clone(),
        headers: input.headers.clone(),
    }
}

fn build_combo_context(
    input: &RouteInput,
    long_context_threshold: u64,
    requested_thinking: Option<ThinkingDirective>,
    simulate: bool,
) -> ComboContext {
    let prompt_prefix_hash = if !input.system_preview.is_empty() || !input.prompt_preview.is_empty()
    {
        let mut prefix = String::new();
        prefix.push_str(&input.system_preview);
        prefix.push('\n');
        // Hash stable prefix (first 256 bytes of prompt) for prompt-cache affinity.
        let p_slice: String = input.prompt_preview.chars().take(256).collect();
        prefix.push_str(&p_slice);
        Some(fnv1a_64(prefix.as_bytes()))
    } else {
        None
    };

    ComboContext {
        estimated_tokens: input.estimated_tokens,
        has_images: input.has_images,
        has_tools: input.has_tools,
        has_thinking: input.has_thinking || requested_thinking.as_ref().is_some_and(|t| t.enabled),
        is_web_search: input.is_web_search,
        session_id: input.session_id.clone(),
        prompt_prefix_hash,
        context_relay_threshold: long_context_threshold,
        requested_thinking,
        simulate,
    }
}

fn infer_family_provider_id(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(&lower);
    if bare.starts_with("claude") {
        Some("anthropic")
    } else if bare.starts_with("gpt-")
        || bare.starts_with("o1")
        || bare.starts_with("o3")
        || bare.starts_with("o4")
        || bare.starts_with("chatgpt")
    {
        Some("openai")
    } else if bare.starts_with("gemini") {
        Some("gemini")
    } else if bare.starts_with("deepseek") {
        Some("deepseek")
    } else if bare.starts_with("grok") {
        Some("xai")
    } else if bare.starts_with("mistral")
        || bare.starts_with("codestral")
        || bare.starts_with("devstral")
        || bare.starts_with("pixtral")
    {
        Some("mistral")
    } else if bare.starts_with("qwen") || bare.starts_with("qwq") {
        Some("dashscope")
    } else if bare.starts_with("kimi") || bare.starts_with("moonshot") {
        Some("moonshot")
    } else if bare.starts_with("glm") {
        Some("zhipu")
    } else if bare.starts_with("minimax") || bare.starts_with("abab") {
        Some("minimax")
    } else {
        None
    }
}
