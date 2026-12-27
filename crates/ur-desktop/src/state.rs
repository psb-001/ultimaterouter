//! Shared application state contract for the Ultimate Router native GPU desktop studio (`ur-desktop`).
//!
//! Serves as the single source of truth across all 10 studio views, the embedded Tokio gateway
//! bridge (`bridge.rs`), the `⌘K` Command Palette, toasts, modals, live telemetry readouts, and
//! deterministic headless `--snap` visual regression scenes.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, TimeZone, Utc};
use rune::{LiveText, TextEdit};
use tokio::sync::mpsc::UnboundedSender;
use ur_agents::{
    AgentConfigSnippet, AgentSpec, DetectedAgent, PatchResult, all_agents, builtin_presets,
    generate_agent_snippet,
};
use ur_core::{
    ApiKeyPolicy, CircuitState, ComboConfig, ComboStrategy, ComboTarget, DEFAULT_HOST,
    DEFAULT_LONG_CONTEXT_THRESHOLD, DEFAULT_PORT, GatewayStatus, ModelUsageBreakdown,
    ProviderAccountConfig, ProviderCategory, ProviderHealthSnapshot, ProviderUsageBreakdown,
    RequestLogEntry, ResilienceConfig, RewriteOp, RouteAttempt, RouteTrace, RoutingRule,
    RuleCondition, RuleMatchKind, RuleOperator, ScenarioRoutingConfig, ServerConfig, ThinkingLevel,
    TokenSaverMode, TokenUsage, UltimateConfig, UsageSummary, VirtualModelsConfig, WireFormat,
    estimate_text_tokens,
};
use ur_providers::{ProviderRegistry, ProviderSpec};
use ur_routing::{ExecutionMode, RouteDecision, RouteInput, RoutingEngine};
use ur_storage::{ApiKeyRecord, ContextArchiveHit, RequestLogDetail, TimeseriesPoint};

use crate::components::StatusTone;

/// Default local API key placeholder used for agent snippet previews before a custom key is issued.
const DEFAULT_SNIPPET_API_KEY: &str = "ur-local-key";

/// Maximum concurrent toast notifications retained in the toast stack.
const MAX_ACTIVE_TOASTS: usize = 5;

// ── 1. Navigation & Studio Views ───────────────────────────────────────────────

/// The 10 primary studio views grouped into 4 sidebar sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NavPage {
    // Group 1 — "Gateway"
    #[default]
    Overview,
    Providers,
    Routing,
    Combos,
    // Group 2 — "Ecosystem"
    Agents,
    Fusion,
    // Group 3 — "Observability"
    Logs,
    Usage,
    Quotas,
    // Group 4 — "Control"
    KeysMcp,
    Settings,
}

impl NavPage {
    /// All 10 studio views in canonical sidebar display order.
    pub const ALL: &'static [NavPage] = &[
        Self::Overview,
        Self::Providers,
        Self::Routing,
        Self::Combos,
        Self::Agents,
        Self::Fusion,
        Self::Logs,
        Self::Usage,
        Self::Quotas,
        Self::KeysMcp,
        Self::Settings,
    ];

    /// Sidebar section headings in display order.
    pub const SECTIONS: &'static [&'static str] =
        &["Gateway", "Ecosystem", "Observability", "Control"];

    /// Returns all 10 pages in canonical order.
    pub const fn all() -> &'static [NavPage] {
        Self::ALL
    }

    /// Returns all 4 sidebar section titles in canonical order.
    pub const fn sections() -> &'static [&'static str] {
        Self::SECTIONS
    }

    /// Returns the pages belonging to a given sidebar section heading.
    pub fn in_section(section: &str) -> &'static [NavPage] {
        match section {
            "Gateway" => &[Self::Overview, Self::Providers, Self::Routing, Self::Combos],
            "Ecosystem" => &[Self::Agents, Self::Fusion],
            "Observability" => &[Self::Logs, Self::Usage, Self::Quotas],
            "Control" => &[Self::KeysMcp, Self::Settings],
            _ => &[],
        }
    }

    /// Stable URL/scene/element identifier for this page.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Providers => "providers",
            Self::Routing => "routing",
            Self::Combos => "combos",
            Self::Agents => "agents",
            Self::Fusion => "fusion",
            Self::Logs => "logs",
            Self::Usage => "usage",
            Self::Quotas => "quotas",
            Self::KeysMcp => "keys-mcp",
            Self::Settings => "settings",
        }
    }

    /// Parse a page from its canonical ID or common shorthand alias (used by `--snap` scenes).
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "overview" | "home" | "dashboard" => Some(Self::Overview),
            "providers" | "provider" | "accounts" => Some(Self::Providers),
            "routing" | "router" | "rules" | "scenarios" => Some(Self::Routing),
            "combos" | "combo" | "strategies" => Some(Self::Combos),
            "agents" | "agent" | "cli" => Some(Self::Agents),
            "fusion" | "search" | "archive" | "virtual" => Some(Self::Fusion),
            "logs" | "log" | "requests" | "inspector" => Some(Self::Logs),
            "quota" | "quotas" => Some(Self::Quotas),
            "usage" | "analytics" | "spend" | "cost" => Some(Self::Usage),
            "keys-mcp" | "keys_mcp" | "keys" | "mcp" | "a2a" => Some(Self::KeysMcp),
            "settings" | "config" | "resilience" => Some(Self::Settings),
            _ => None,
        }
    }

    /// Concise human-readable title rendered in the sidebar and page header.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Providers => "Providers",
            Self::Routing => "Routing",
            Self::Combos => "Combos",
            Self::Agents => "Agents",
            Self::Fusion => "Fusion",
            Self::Logs => "Logs",
            Self::Usage => "Usage",
            Self::Quotas => "Quota Tracker",
            Self::KeysMcp => "Keys & MCP",
            Self::Settings => "Settings",
        }
    }

    /// Descriptive Kumo header subtitle for the page.
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Overview => {
                "Live gateway telemetry, active upstreams, throughput, and request health."
            }
            Self::Providers => {
                "575 built-in AI providers, OAuth PKCE/Device logins, API keys, and local discovery."
            }
            Self::Routing => {
                "CCR automatic scenarios, priority rules, rewrite ops, and live route simulator."
            }
            Self::Combos => {
                "22 multi-target load-balancing, failover, fusion, and pipeline strategies."
            }
            Self::Agents => {
                "42 coding agents, IDEs, and CLI tools with atomic config patching and rollback."
            }
            Self::Fusion => {
                "Parallel multi-model consensus panels, vision bridge, web search, and context archive."
            }
            Self::Logs => {
                "Real-time request inspector with wire payloads, token metrics, and routing traces."
            }
            Self::Quotas => "Account balances and reset times · refreshed every five minutes",
            Self::Usage => {
                "Token accounting, prompt cache savings, provider spend, and 24-hour analytics."
            }
            Self::KeysMcp => {
                "Scoped client API keys, RPM/budget guardrails, and MCP / A2A protocol endpoints."
            }
            Self::Settings => {
                "Gateway host binding, 3-layer resilience tuning, CCR migration, and raw JSON."
            }
        }
    }

    /// Sidebar navigation group heading (`"Gateway"`, `"Ecosystem"`, `"Observability"`, `"Control"`).
    pub const fn section(self) -> &'static str {
        match self {
            Self::Overview | Self::Providers | Self::Routing | Self::Combos => "Gateway",
            Self::Agents | Self::Fusion => "Ecosystem",
            Self::Logs | Self::Usage | Self::Quotas => "Observability",
            Self::KeysMcp | Self::Settings => "Control",
        }
    }

    /// Keyboard shortcut digit for `⌘1`–`⌘9` and `⌘0` (Settings).
    pub const fn shortcut_index(self) -> usize {
        match self {
            Self::Overview => 1,
            Self::Providers => 2,
            Self::Routing => 3,
            Self::Combos => 4,
            Self::Agents => 5,
            Self::Fusion => 6,
            Self::Logs => 7,
            Self::Usage => 8,
            Self::Quotas => 11,
            Self::KeysMcp => 9,
            Self::Settings => 0,
        }
    }

    /// Formatted keyboard shortcut badge (`"⌘1"`..`"⌘9"`, `"⌘0"`).
    pub const fn shortcut_label(self) -> &'static str {
        match self {
            Self::Overview => "⌘1",
            Self::Providers => "⌘2",
            Self::Routing => "⌘3",
            Self::Combos => "⌘4",
            Self::Agents => "⌘5",
            Self::Fusion => "⌘6",
            Self::Logs => "⌘7",
            Self::Usage => "⌘8",
            Self::Quotas => "⌘U",
            Self::KeysMcp => "⌘9",
            Self::Settings => "⌘0",
        }
    }

    /// Resolve a `NavPage` from its `shortcut_index` (`1..=9`, plus `0` or `10` for `Settings`).
    pub const fn from_shortcut_index(index: usize) -> Option<Self> {
        match index {
            1 => Some(Self::Overview),
            2 => Some(Self::Providers),
            3 => Some(Self::Routing),
            4 => Some(Self::Combos),
            5 => Some(Self::Agents),
            6 => Some(Self::Fusion),
            7 => Some(Self::Logs),
            8 => Some(Self::Usage),
            11 => Some(Self::Quotas),
            9 => Some(Self::KeysMcp),
            0 | 10 => Some(Self::Settings),
            _ => None,
        }
    }

    /// Resolve a `NavPage` from a pressed digit character (`'1'..='9'`, `'0'`).
    pub const fn from_shortcut_key(ch: char) -> Option<Self> {
        match ch {
            '1' => Some(Self::Overview),
            '2' => Some(Self::Providers),
            '3' => Some(Self::Routing),
            '4' => Some(Self::Combos),
            '5' => Some(Self::Agents),
            '6' => Some(Self::Fusion),
            '7' => Some(Self::Logs),
            '8' => Some(Self::Usage),
            'u' | 'U' => Some(Self::Quotas),
            '9' => Some(Self::KeysMcp),
            '0' => Some(Self::Settings),
            _ => None,
        }
    }
}

// ── 2. Backend Command Channel Contract ────────────────────────────────────────

/// Asynchronous commands dispatched from Rune UI event handlers to the embedded Tokio gateway bridge.
#[derive(Debug, Clone)]
pub enum BackendCommand {
    ToggleGateway(bool),
    RefreshAll,
    UpsertAccount(ProviderAccountConfig),
    SetAccountEffort(String, String),
    DeleteAccount(String),
    TestAccount(String),
    RefreshProviderModels(String),
    RefreshQuotas,
    ProbeModels {
        targets: Vec<String>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    DiscoverLocalProviders,
    SaveScenarios(ScenarioRoutingConfig),
    UpsertRule(RoutingRule),
    DeleteRule(String),
    SimulateRoute(RouteInput),
    UpsertCombo(ComboConfig),
    DeleteCombo(String),
    ApplyPreset(String),
    SetupAgent {
        changes: ur_agents::ModelChanges,
        live: bool,
        agent_id: String,
        dry_run: bool,
        model: Option<String>,
    },
    SaveResilience(ResilienceConfig),
    SaveVirtualModels(VirtualModelsConfig),
    CreateApiKey {
        name: String,
        rpm_limit: Option<u32>,
        daily_budget_usd: Option<f64>,
    },
    DeleteApiKey(String),
    SearchArchive(String),
    SaveRawConfigJson(String),
    ImportCcrConfig(Option<String>),
    ResetCircuit(String),
    StartOAuth {
        provider_id: String,
        attempt: uuid::Uuid,
        cancelled: tokio::sync::watch::Receiver<bool>,
    },
    CompleteOAuth {
        label: String,
        provider_id: String,
        account_id: Option<String>,
        attempt: uuid::Uuid,
        cancelled: tokio::sync::watch::Receiver<bool>,
        token: Box<ur_providers::OAuthTokenResponse>,
    },
}

// ── 3. Provider & Log Filter Enums ─────────────────────────────────────────────

/// Faceted category tabs for browsing the 574-provider catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProviderFilterCategory {
    #[default]
    All,
    Configured,
    OAuth,
    Free,
    ApiKey,
    WebCookie,
    Local,
    Search,
    Media,
    CloudAgent,
}

impl ProviderFilterCategory {
    /// All filter categories in UI tab order.
    pub const ALL: &'static [ProviderFilterCategory] = &[
        Self::All,
        Self::Configured,
        Self::OAuth,
        Self::Free,
        Self::ApiKey,
        Self::WebCookie,
        Self::Local,
        Self::Search,
        Self::Media,
        Self::CloudAgent,
    ];

    /// Returns all filter categories in UI order.
    pub const fn all() -> &'static [ProviderFilterCategory] {
        Self::ALL
    }

    /// Display label for segmented pills / filter chips.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Configured => "Configured",
            Self::OAuth => "OAuth",
            Self::Free => "Free",
            Self::ApiKey => "API Key",
            Self::WebCookie => "Web Cookie",
            Self::Local => "Local",
            Self::Search => "Search",
            Self::Media => "Media",
            Self::CloudAgent => "Cloud Agent",
        }
    }

    /// Returns `true` if `spec` belongs to this filter bucket given whether an account is configured.
    pub fn matches(self, spec: &ProviderSpec, is_configured: bool) -> bool {
        match self {
            Self::All => true,
            Self::Configured => is_configured,
            Self::OAuth => spec.category == ProviderCategory::OAuth || spec.oauth.is_some(),
            Self::Free => {
                matches!(
                    spec.category,
                    ProviderCategory::Free | ProviderCategory::FreeTier
                ) || spec.free_tier
            }
            Self::ApiKey => matches!(
                spec.category,
                ProviderCategory::ApiKey
                    | ProviderCategory::UpstreamProxy
                    | ProviderCategory::Custom
            ),
            Self::WebCookie => spec.category == ProviderCategory::WebCookie,
            Self::Local => spec.category == ProviderCategory::Local,
            Self::Search => spec.category == ProviderCategory::Search,
            Self::Media => matches!(
                spec.category,
                ProviderCategory::Audio
                    | ProviderCategory::Image
                    | ProviderCategory::Video
                    | ProviderCategory::Embedding
            ),
            Self::CloudAgent => spec.category == ProviderCategory::CloudAgent,
        }
    }
}

/// Status filter pill for the live Request Logs inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LogStatusFilter {
    #[default]
    All,
    Ok,
    Error,
}

impl LogStatusFilter {
    pub const ALL: &'static [LogStatusFilter] = &[Self::All, Self::Ok, Self::Error];

    pub const fn all() -> &'static [LogStatusFilter] {
        Self::ALL
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Ok => "2xx OK",
            Self::Error => "Errors",
        }
    }

    pub const fn matches(self, status_code: u16) -> bool {
        match self {
            Self::All => true,
            Self::Ok => status_code >= 200 && status_code < 400,
            Self::Error => status_code == 0 || status_code >= 400,
        }
    }
}

// ── 4. Modal, Form, Telemetry, Toast & View-Model Structs ──────────────────────

/// Modal form state for adding or editing a provider credential/account.
#[derive(Debug, Clone)]
pub struct AddProviderModalState {
    pub open: bool,
    pub advanced: bool,
    pub saving: bool,
    pub provider_id: String,
    pub label_edit: TextEdit,
    pub api_key_edit: TextEdit,
    pub base_url_edit: TextEdit,
    pub models_edit: TextEdit,
    pub effort: Option<String>,
    pub oauth_url: Option<String>,
    pub oauth_code: Option<String>,
    oauth_attempt: Option<(uuid::Uuid, tokio::sync::watch::Sender<bool>)>,
    pub error: Option<String>,
}

impl Default for AddProviderModalState {
    fn default() -> Self {
        Self {
            open: false,
            advanced: false,
            saving: false,
            provider_id: String::new(),
            label_edit: TextEdit::new(""),
            api_key_edit: TextEdit::new(""),
            base_url_edit: TextEdit::new(""),
            models_edit: TextEdit::new(""),
            effort: None,
            oauth_url: None,
            oauth_code: None,
            oauth_attempt: None,
            error: None,
        }
    }
}

impl AddProviderModalState {
    /// Open the modal pre-populated from a built-in catalog [`ProviderSpec`].
    pub fn open_for_spec(&mut self, spec: &ProviderSpec) {
        self.clear_oauth();
        self.open = true;
        self.advanced = false;
        self.saving = false;
        self.effort = None;
        self.provider_id = spec.id.clone();
        self.label_edit.replace_text(spec.name.clone());
        self.api_key_edit.clear();
        self.base_url_edit.replace_text(spec.base_url.clone());
        self.models_edit.clear();
        self.error = None;
    }

    /// Open the modal pre-populated from an existing [`ProviderAccountConfig`] for editing.
    pub fn open_for_account(&mut self, account: &ProviderAccountConfig) {
        self.clear_oauth();
        self.open = true;
        self.advanced = false;
        self.saving = false;
        self.effort = None;
        self.provider_id = account.provider_id.clone();
        self.label_edit.replace_text(account.label.clone());
        self.api_key_edit
            .replace_text(account.api_key.clone().unwrap_or_default());
        self.base_url_edit
            .replace_text(account.base_url_override.clone().unwrap_or_default());
        self.models_edit.replace_text(account.models.join(", "));
        self.error = None;
    }

    /// Close the modal and clear transient error/OAuth state.
    pub fn close(&mut self) {
        self.open = false;
        self.saving = false;
        self.clear_oauth();
        self.error = None;
    }

    pub fn oauth_pending(&self) -> bool {
        self.oauth_attempt.is_some()
    }

    pub fn matches_oauth(&self, attempt: uuid::Uuid) -> bool {
        self.oauth_attempt
            .as_ref()
            .is_some_and(|(id, _)| *id == attempt)
    }

    pub fn clear_oauth(&mut self) {
        if let Some((_, sender)) = self.oauth_attempt.take() {
            sender.send_replace(true);
        }
        self.oauth_url = None;
        self.oauth_code = None;
    }

    pub fn oauth_command(&mut self) -> Option<BackendCommand> {
        if self.oauth_pending() || self.saving {
            return None;
        }
        let attempt = uuid::Uuid::new_v4();
        let (sender, cancelled) = tokio::sync::watch::channel(false);
        self.oauth_attempt = Some((attempt, sender));
        self.error = None;
        Some(BackendCommand::StartOAuth {
            provider_id: self.provider_id.clone(),
            attempt,
            cancelled,
        })
    }

    /// Validate modal fields and construct a [`ProviderAccountConfig`] ready for `UpsertAccount`.
    pub fn to_account_config(
        &self,
        existing_id: Option<&str>,
    ) -> Result<ProviderAccountConfig, String> {
        let provider_id = self.provider_id.trim();
        if provider_id.is_empty() {
            return Err("Select a provider before saving.".to_string());
        }

        let label = self.label_edit.text.trim();
        let label = if label.is_empty() {
            ProviderRegistry::global()
                .get(provider_id)
                .map(|s| s.name.as_str())
                .unwrap_or(provider_id)
                .to_string()
        } else {
            label.to_string()
        };

        let api_key = non_empty_trimmed(&self.api_key_edit.text);
        let base_url_override = non_empty_trimmed(&self.base_url_edit.text).filter(|url| {
            ProviderRegistry::global()
                .get(provider_id)
                .is_none_or(|spec| spec.base_url.trim() != url.as_str())
        });
        if provider_id == "custom-openai" && base_url_override.is_none() {
            return Err("Enter the base URL for this provider.".into());
        }

        let models: Vec<String> = self
            .models_edit
            .text
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        let id = existing_id
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("acct-{provider_id}-{}", uuid::Uuid::new_v4()));

        Ok(ProviderAccountConfig {
            id,
            provider_id: provider_id.to_string(),
            label,
            api_key,
            base_url_override,
            models,
            ..ProviderAccountConfig::default()
        })
    }
}

/// Modal form state for creating or editing a multi-target routing Combo.
#[derive(Debug, Clone)]
pub struct CreateComboModalState {
    pub open: bool,
    pub name_edit: TextEdit,
    pub strategy_idx: usize,
    pub targets_edit: TextEdit,
    pub judge_edit: TextEdit,
    pub sticky_limit_edit: TextEdit,
    pub error: Option<String>,
}

impl Default for CreateComboModalState {
    fn default() -> Self {
        Self {
            open: false,
            name_edit: TextEdit::new(""),
            strategy_idx: 0,
            targets_edit: TextEdit::new(""),
            judge_edit: TextEdit::new(""),
            sticky_limit_edit: TextEdit::new("0"),
            error: None,
        }
    }
}

impl CreateComboModalState {
    /// Currently selected [`ComboStrategy`] from `ComboStrategy::all()`.
    pub fn selected_strategy(&self) -> ComboStrategy {
        ComboStrategy::all()
            .get(self.strategy_idx)
            .copied()
            .unwrap_or(ComboStrategy::Priority)
    }

    /// Select a [`ComboStrategy`] by value.
    pub fn set_strategy(&mut self, strategy: ComboStrategy) {
        if let Some(pos) = ComboStrategy::all().iter().position(|s| *s == strategy) {
            self.strategy_idx = pos;
        }
    }

    /// Open a clean modal for authoring a new combo.
    pub fn open_new(&mut self) {
        self.open = true;
        self.name_edit.clear();
        self.strategy_idx = 0;
        self.targets_edit.replace_text(
            "anthropic,claude-sonnet-4-6\nopenai,gpt-5-codex\ndeepseek,deepseek-chat",
        );
        self.judge_edit.clear();
        self.sticky_limit_edit.replace_text("0");
        self.error = None;
    }

    /// Open the modal pre-filled from an existing [`ComboConfig`].
    pub fn open_for_combo(&mut self, combo: &ComboConfig) {
        self.open = true;
        self.name_edit.replace_text(combo.name.clone());
        self.set_strategy(combo.strategy);
        let lines = combo
            .targets
            .iter()
            .map(|t| t.target.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        self.targets_edit.replace_text(lines);
        self.judge_edit
            .replace_text(combo.judge_model.clone().unwrap_or_default());
        self.sticky_limit_edit
            .replace_text(combo.sticky_limit.to_string());
        self.error = None;
    }

    /// Close the modal and reset validation errors.
    pub fn close(&mut self) {
        self.open = false;
        self.error = None;
    }

    /// Validate fields and build a [`ComboConfig`] ready for `BackendCommand::UpsertCombo`.
    pub fn to_combo_config(&self, existing_id: Option<&str>) -> Result<ComboConfig, String> {
        let name = self.name_edit.text.trim();
        if name.is_empty() {
            return Err("Combo name is required.".to_string());
        }

        let target_lines: Vec<&str> = self
            .targets_edit
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if target_lines.is_empty() {
            return Err("Add at least one upstream target (one per line, e.g. anthropic,claude-sonnet-4-6).".to_string());
        }

        let sticky_text = self.sticky_limit_edit.text.trim();
        let sticky_limit: u32 = if sticky_text.is_empty() {
            0
        } else {
            sticky_text
                .parse::<u32>()
                .map_err(|_| format!("Invalid sticky limit '{sticky_text}': expected integer."))?
        };

        let strategy = self.selected_strategy();
        let judge_model = non_empty_trimmed(&self.judge_edit.text);
        if strategy == ComboStrategy::Fusion && judge_model.is_none() {
            return Err(
                "Fusion combos require a judge model (e.g. anthropic,claude-opus-4-6).".to_string(),
            );
        }

        let targets = target_lines
            .into_iter()
            .enumerate()
            .map(|(idx, line)| ComboTarget {
                target: line.to_string(),
                account_id: None,
                model: None,
                weight: 1,
                priority: ((idx as i32) + 1) * 10,
                enabled: true,
                role: None,
            })
            .collect();

        let id = existing_id
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("combo-{}", slugify_id(name)));

        Ok(ComboConfig {
            id,
            name: name.to_string(),
            strategy,
            targets,
            judge_model,
            sticky_limit,
            max_retries: 3,
            enabled: true,
        })
    }
}

/// Modal form state for issuing a new scoped gateway client API key.
#[derive(Debug, Clone)]
pub struct CreateKeyModalState {
    pub open: bool,
    pub name_edit: TextEdit,
    pub rpm_edit: TextEdit,
    pub budget_edit: TextEdit,
    pub revealed_secret: Option<String>,
}

impl Default for CreateKeyModalState {
    fn default() -> Self {
        Self {
            open: false,
            name_edit: TextEdit::new(""),
            rpm_edit: TextEdit::new(""),
            budget_edit: TextEdit::new(""),
            revealed_secret: None,
        }
    }
}

impl CreateKeyModalState {
    pub fn open_new(&mut self) {
        self.open = true;
        self.name_edit.clear();
        self.rpm_edit.replace_text("120");
        self.budget_edit.replace_text("25.00");
        self.revealed_secret = None;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.revealed_secret = None;
    }

    /// Validate fields and produce a [`BackendCommand::CreateApiKey`].
    pub fn parse_command(&self) -> Result<BackendCommand, String> {
        let name = self.name_edit.text.trim();
        if name.is_empty() {
            return Err("API key name is required.".to_string());
        }

        let rpm_limit =
            match non_empty_trimmed(&self.rpm_edit.text) {
                Some(raw) => Some(raw.parse::<u32>().map_err(|_| {
                    format!("Invalid RPM limit '{raw}': expected positive integer.")
                })?),
                None => None,
            };

        let daily_budget_usd = match non_empty_trimmed(&self.budget_edit.text) {
            Some(raw) => {
                let parsed = raw
                    .trim_start_matches('$')
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid daily budget '{raw}': expected USD amount."))?;
                if !parsed.is_finite() || parsed < 0.0 {
                    return Err("Daily budget must be a non-negative number.".to_string());
                }
                Some(parsed)
            }
            None => None,
        };

        Ok(BackendCommand::CreateApiKey {
            name: name.to_string(),
            rpm_limit,
            daily_budget_usd,
        })
    }
}

/// Interactive inputs & cached decision for the Live Route Simulator in the Routing view.
#[derive(Debug, Clone)]
pub struct RouteSimState {
    pub model_edit: TextEdit,
    pub prompt_edit: TextEdit,
    pub tokens_edit: TextEdit,
    pub has_images: bool,
    pub has_tools: bool,
    pub has_thinking: bool,
    pub is_web_search: bool,
    pub is_background: bool,
    pub last_decision: Option<SimulatedRouteView>,
}

impl Default for RouteSimState {
    fn default() -> Self {
        Self {
            model_edit: TextEdit::new("claude-sonnet-4-6"),
            prompt_edit: TextEdit::new(""),
            tokens_edit: TextEdit::new(""),
            has_images: false,
            has_tools: false,
            has_thinking: false,
            is_web_search: false,
            is_background: false,
            last_decision: None,
        }
    }
}

impl RouteSimState {
    /// Convert the simulator form fields into a real [`ur_routing::RouteInput`].
    pub fn to_route_input(&self) -> RouteInput {
        let prompt = self.prompt_edit.text.trim().to_string();
        let explicit_tokens = self.tokens_edit.text.trim().parse::<u64>().ok();
        let estimated_tokens = explicit_tokens.unwrap_or_else(|| {
            let text_toks = if prompt.is_empty() {
                1_200
            } else {
                estimate_text_tokens(&prompt).max(64)
            };
            if self.has_images {
                text_toks.saturating_add(ur_core::DEFAULT_IMAGE_TOKENS)
            } else {
                text_toks
            }
        });

        let subagent_model_tag = ur_routing::extract_subagent_model_tag(&prompt);

        RouteInput {
            model: self.model_edit.text.trim().to_string(),
            client_format: WireFormat::AnthropicMessages,
            estimated_tokens,
            has_images: self.has_images,
            has_tools: self.has_tools || self.is_web_search,
            has_thinking: self.has_thinking,
            is_web_search: self.is_web_search,
            is_background: self.is_background,
            subagent_model_tag,
            prompt_preview: prompt,
            system_preview: String::new(),
            message_count: 1,
            tool_count: usize::from(self.has_tools) + usize::from(self.is_web_search),
            stream: true,
            profile_name: None,
            session_id: Some("sim-preview".to_string()),
            headers: HashMap::new(),
        }
    }
}

/// Explainable UI view-model summarizing a [`RouteDecision`] from the Live Route Simulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulatedRouteView {
    pub provider_id: String,
    pub model: String,
    pub scenario: String,
    pub matched_rule: Option<String>,
    pub combo_name: Option<String>,
    pub thinking_summary: Option<String>,
    pub estimated_tokens: u64,
    pub steps: Vec<String>,
}

impl SimulatedRouteView {
    /// Project a real [`ur_routing::RouteDecision`] into a concise, explainable UI summary.
    pub fn from_decision(decision: &RouteDecision) -> Self {
        let primary = decision.candidates.first();
        let provider_id = primary
            .map(|c| c.provider_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| decision.trace.resolved_provider.clone());
        let model = primary
            .map(|c| c.model.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| decision.trace.resolved_model.clone());

        let matched_rule = decision
            .matched_rule
            .clone()
            .or_else(|| decision.trace.matched_rule_name.clone());

        let thinking_summary = decision.thinking.as_ref().map(|dir| {
            if !dir.enabled {
                format!("{} (disabled)", dir.level)
            } else if let Some(budget) = dir.budget_tokens {
                format!(
                    "{} ({} tok budget)",
                    dir.level,
                    format_u64_commas(u64::from(budget))
                )
            } else {
                format!("{} (adaptive)", dir.level)
            }
        });

        let mut steps = Vec::with_capacity(8);
        let req_model = if decision.trace.requested_model.is_empty() {
            "<default>"
        } else {
            decision.trace.requested_model.as_str()
        };
        steps.push(format!(
            "1. Parsed request model '{req_model}' · ~{} estimated input tokens",
            format_u64_commas(decision.trace.estimated_input_tokens)
        ));

        if let Some(rule) = &matched_rule {
            steps.push(format!("2. Matched composable routing rule '{rule}'"));
        }

        if let Some(combo) = &decision.combo_name {
            let strat = decision
                .trace
                .combo_strategy
                .map(|s| s.as_str())
                .unwrap_or("priority");
            steps.push(format!("Resolved combo '{combo}' using '{strat}' strategy"));
        }

        steps.push(format!(
            "Classification / path: scenario '{}'",
            decision.scenario
        ));

        match &decision.execution_mode {
            ExecutionMode::Single => {
                if let Some(cand) = primary {
                    let acct = cand
                        .account_id
                        .as_deref()
                        .map(|a| format!(" (account: {a})"))
                        .unwrap_or_default();
                    steps.push(format!(
                        "Primary target: {}/{}{} — {}",
                        cand.provider_id, cand.model, acct, cand.reason
                    ));
                }
                if decision.candidates.len() > 1 {
                    let backups = decision
                        .candidates
                        .iter()
                        .skip(1)
                        .take(3)
                        .map(|c| format!("{}/{}", c.provider_id, c.model))
                        .collect::<Vec<_>>()
                        .join(" → ");
                    steps.push(format!(
                        "Failover chain ({} standby): {backups}",
                        decision.candidates.len() - 1
                    ));
                }
            }
            ExecutionMode::Fusion { panel, judge } => {
                let panel_list = panel
                    .iter()
                    .map(|c| format!("{}/{}", c.provider_id, c.model))
                    .collect::<Vec<_>>()
                    .join(", ");
                steps.push(format!(
                    "Fusion parallel panel ({} models): {panel_list}",
                    panel.len()
                ));
                steps.push(format!(
                    "Fusion judge synthesizer: {}/{}",
                    judge.provider_id, judge.model
                ));
            }
            ExecutionMode::Pipeline { stages } => {
                let chain = stages
                    .iter()
                    .map(|c| format!("{}/{}", c.provider_id, c.model))
                    .collect::<Vec<_>>()
                    .join(" → ");
                steps.push(format!(
                    "Sequential pipeline ({} stages): {chain}",
                    stages.len()
                ));
            }
        }

        if let Some(summary) = &thinking_summary {
            steps.push(format!("Thinking directive applied: {summary}"));
        }

        if !decision.rewrites.is_empty() {
            steps.push(format!(
                "Request rewrites queued: {} operation(s)",
                decision.rewrites.len()
            ));
        }

        Self {
            provider_id,
            model,
            scenario: decision.scenario.clone(),
            matched_rule,
            combo_name: decision.combo_name.clone(),
            thinking_summary,
            estimated_tokens: decision.trace.estimated_input_tokens,
            steps,
        }
    }
}

/// Connectivity test outcome banner displayed in the Providers view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTestBanner {
    pub account_id: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
}

/// Ephemeral Kumo toast notification rendered in the bottom-right viewport overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct ToastMessage {
    pub id: u64,
    pub title: String,
    pub description: Option<String>,
    pub tone: StatusTone,
    pub expires_at_secs: f64,
}

/// Compact view-model for a scoped client API key displayed in the Keys & MCP view.
#[derive(Debug, Clone, PartialEq)]
pub struct UiKeySummary {
    pub id: String,
    pub name: String,
    pub key_prefix: String,
    pub enabled: bool,
    pub total_requests: u64,
    pub total_cost_usd: f64,
    pub rpm_limit: Option<u32>,
    pub daily_budget_usd: Option<f64>,
}

impl From<&ApiKeyRecord> for UiKeySummary {
    fn from(record: &ApiKeyRecord) -> Self {
        Self {
            id: record.policy.id.clone(),
            name: record.policy.name.clone(),
            key_prefix: record.policy.key_prefix.clone(),
            enabled: record.policy.enabled,
            total_requests: record.total_requests,
            total_cost_usd: record.total_cost_usd,
            rpm_limit: record.policy.rpm_limit,
            daily_budget_usd: record.policy.daily_budget_usd,
        }
    }
}

impl From<ApiKeyRecord> for UiKeySummary {
    fn from(record: ApiKeyRecord) -> Self {
        Self::from(&record)
    }
}

/// View-model row for one of the 42 supported coding agents / IDEs / CLI tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRowView {
    pub spec: &'static AgentSpec,
    pub installed: bool,
    pub binary_path: Option<String>,
    pub configured_for_ur: bool,
    pub detected_model: Option<String>,
    pub models: Vec<String>,
    pub live_route: bool,
    pub snippet: AgentConfigSnippet,
}

impl AgentRowView {
    /// Construct an unprobed row directly from a static catalog [`AgentSpec`].
    pub fn from_spec(spec: &'static AgentSpec, base_url: &str, api_key: &str) -> Self {
        let snippet = generate_agent_snippet(spec.id, base_url, api_key, None)
            .unwrap_or_else(|_| fallback_agent_snippet(spec, base_url));
        Self {
            spec,
            installed: false,
            binary_path: None,
            configured_for_ur: false,
            detected_model: None,
            models: vec![],
            live_route: false,
            snippet,
        }
    }

    /// Construct a live-detected row from [`ur_agents::DetectedAgent`].
    pub fn from_detected(
        spec: &'static AgentSpec,
        detected: &DetectedAgent,
        base_url: &str,
        api_key: &str,
    ) -> Self {
        let snippet = generate_agent_snippet(spec.id, base_url, api_key, None)
            .unwrap_or_else(|_| fallback_agent_snippet(spec, base_url));
        let binary_path = detected
            .binary_path
            .as_ref()
            .or(detected.app_path.as_ref())
            .map(|p| p.display().to_string());
        Self {
            spec,
            installed: detected.installed,
            binary_path,
            configured_for_ur: detected.pointed_at_router,
            models: detected
                .config_path
                .as_deref()
                .filter(|_| detected.pointed_at_router)
                .map(|path| ur_agents::read_model_list(spec.id, path))
                .unwrap_or_default(),
            live_route: detected.config_path.as_deref().is_some_and(|path| {
                matches!(spec.id, "pi" | "opencode")
                    && path.metadata().is_ok_and(|m| m.len() < 4_194_304)
                    && std::fs::read_to_string(path)
                        .is_ok_and(|raw| raw.contains(&format!("/agent/{}/v1", spec.id)))
            }),
            detected_model: if spec.id == "pi" {
                detected
                    .config_path
                    .as_deref()
                    .and_then(|path| ur_agents::detect_pi_router_model(path, base_url))
            } else {
                None
            },
            snippet,
        }
    }
}

pub struct AgentSetupFeedback {
    pub agent_id: String,
    pub message: String,
    pub tone: StatusTone,
    pub preview: Option<PatchResult>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct AgentModelSelection {
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
}

impl AgentModelSelection {
    pub fn from_target(target: &str) -> Option<Self> {
        let (provider, model) = target.split_once('/')?;
        if provider.trim().is_empty() || model.trim().is_empty() {
            return None;
        }
        Some(Self {
            provider_id: Some(provider.into()),
            model_id: Some(model.into()),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.provider_id.is_none() && self.model_id.is_none()
    }
}

/// Actionable item displayed inside the `⌘K` Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteAction {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub category: &'static str,
    pub shortcut: Option<&'static str>,
    pub kind: PaletteActionKind,
}

/// Typed dispatch target for a [`PaletteAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteActionKind {
    Navigate(NavPage),
    ToggleGateway,
    ToggleTheme,
    RefreshAll,
    DiscoverLocalProviders,
    OpenAddProvider(String),
    OpenNewCombo,
    OpenNewApiKey,
    ApplyPreset(String),
    SelectAgent(String),
}

// ── 5. Single Shared Application State (`AppState`) ────────────────────────────

/// Root mutable state owned by the Rune desktop runtime and shared across all 10 studio views.
pub struct AppState {
    // ── Navigation & Shell ──────────────────────────────────────────────────
    pub page: NavPage,
    pub sidebar_collapsed: bool,
    /// `None` = follow OS appearance, `Some(true)` = force Dark, `Some(false)` = force Light.
    pub theme_override: Option<bool>,
    pub command_palette_open: bool,
    pub palette_query: TextEdit,
    pub palette_selected: usize,
    pub open_dropdown: Option<String>,
    pub toasts: Vec<ToastMessage>,
    pub next_toast_id: u64,
    pub now_secs: f64,
    pub copied_key: Option<String>,
    pub copied_until_secs: f64,

    // ── Live Gateway Snapshot ───────────────────────────────────────────────
    pub gateway_running: bool,
    pub gateway_host: String,
    pub gateway_port: u16,
    pub status: GatewayStatus,
    pub config: UltimateConfig,
    pub config_revision: String,
    pub health: Vec<ProviderHealthSnapshot>,
    pub usage: UsageSummary,
    pub timeseries: Vec<TimeseriesPoint>,
    pub logs: Vec<RequestLogEntry>,
    pub selected_log_id: Option<String>,
    pub selected_log_detail: Option<RequestLogDetail>,
    pub log_details: HashMap<String, RequestLogDetail>,
    pub api_keys: Vec<UiKeySummary>,
    pub agents: Vec<AgentRowView>,
    pub agent_filter: TextEdit,
    pub selected_agent_id: Option<String>,
    pub agent_model_selection: AgentModelSelection,
    pub model_changes: HashMap<String, ur_agents::ModelChanges>,
    pub agent_drafts: HashMap<String, AgentModelSelection>,
    pub saved_agent_targets: HashMap<String, String>,
    pub last_saved_agent_model: AgentModelSelection,
    pub agent_provider_picker: rune_kit::ComboboxState,
    pub agent_model_picker: rune_kit::ComboboxState,
    pub agent_effort_picker: rune_kit::ComboboxState,
    pub agent_details_open: bool,
    pub probe_results: HashMap<String, &'static str>,
    pub probe_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub probe_confirm: Vec<String>,
    pub probe_done: usize,
    pub probe_ok: usize,
    pub probe_total: usize,
    pub probe_status: &'static str,
    pub agent_setup_pending: bool,
    pub agent_setup_feedback: Option<AgentSetupFeedback>,
    pub archive_query: TextEdit,
    pub archive_hits: Vec<ContextArchiveHit>,
    pub live_rps: LiveText,
    pub live_tps: LiveText,

    // ── Providers View State ────────────────────────────────────────────────
    pub provider_search: TextEdit,
    pub provider_category: ProviderFilterCategory,
    pub selected_provider_id: Option<String>,
    pub add_provider_modal: AddProviderModalState,
    pub last_test_result: Option<AccountTestBanner>,
    pub discovered_models: HashMap<String, Vec<String>>,
    pub account_efforts: HashMap<String, String>,
    pub quota_generation: u64,
    pub account_quotas: HashMap<String, String>,
    pub account_identities: HashMap<String, String>,

    // ── Routing View State ──────────────────────────────────────────────────
    pub scenario_default_edit: TextEdit,
    pub scenario_background_edit: TextEdit,
    pub scenario_think_edit: TextEdit,
    pub scenario_long_ctx_edit: TextEdit,
    pub scenario_threshold_edit: TextEdit,
    pub scenario_web_search_edit: TextEdit,
    pub scenario_image_edit: TextEdit,
    pub route_sim: RouteSimState,
    pub rule_name_edit: TextEdit,
    pub rule_prefix_edit: TextEdit,
    pub rule_target_edit: TextEdit,

    // ── Combos View State ───────────────────────────────────────────────────
    pub combo_modal: CreateComboModalState,
    pub selected_combo_id: Option<String>,

    // ── Fusion / Virtual Models View State ──────────────────────────────────
    pub vision_bridge_edit: TextEdit,
    pub web_search_provider_edit: TextEdit,
    pub web_search_key_edit: TextEdit,

    // ── Logs View State ─────────────────────────────────────────────────────
    pub log_search: TextEdit,
    pub log_status_filter: LogStatusFilter,
    pub logs_paused: bool,
    /// `0` = Overview, `1` = Payload, `2` = Trace.
    pub log_inspector_tab: usize,

    // ── Keys & MCP View State ───────────────────────────────────────────────
    pub create_key_modal: CreateKeyModalState,

    // ── Settings View State ─────────────────────────────────────────────────
    pub config_editor: TextEdit,
    pub ccr_import_path: TextEdit,
    pub settings_dirty: bool,
    pub settings_error: Option<String>,
    pub host_edit: TextEdit,
    pub port_edit: TextEdit,

    // ── Background Tokio Command Channel ────────────────────────────────────
    pub cmd_tx: Option<UnboundedSender<BackendCommand>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    /// Construct a clean live-boot [`AppState`] backed by the full 574-provider global catalog
    /// and all 42 coding agents, ready to be hydrated from the embedded gateway by `bridge.rs`.
    pub fn new() -> Self {
        // Warm the static 574-provider catalog singleton so initial Providers paint is O(1).
        let _catalog_count = ProviderRegistry::global().len();

        let now = Utc::now();
        let config = UltimateConfig::default();
        let host = config.server.host.clone();
        let port = config.server.port;
        let base_url = format!("http://{host}:{port}");
        let agents = build_default_agent_rows(&base_url, DEFAULT_SNIPPET_API_KEY);
        let config_json =
            serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_string());

        let mut state = Self {
            page: NavPage::Overview,
            sidebar_collapsed: false,
            theme_override: None,
            command_palette_open: false,
            palette_query: TextEdit::new(""),
            palette_selected: 0,
            open_dropdown: None,
            toasts: Vec::new(),
            next_toast_id: 1,
            now_secs: 0.0,
            copied_key: None,
            copied_until_secs: 0.0,

            gateway_running: false,
            gateway_host: host.clone(),
            gateway_port: port,
            status: empty_gateway_status(&host, port, now),
            config,
            config_revision: String::new(),
            health: Vec::new(),
            usage: empty_usage_summary(now),
            timeseries: Vec::new(),
            logs: Vec::new(),
            selected_log_id: None,
            selected_log_detail: None,
            log_details: HashMap::new(),
            api_keys: Vec::new(),
            agents,
            agent_filter: TextEdit::new(""),
            selected_agent_id: None,
            agent_model_selection: AgentModelSelection::default(),
            model_changes: HashMap::new(),
            agent_drafts: HashMap::new(),
            saved_agent_targets: HashMap::new(),
            last_saved_agent_model: AgentModelSelection::default(),
            agent_provider_picker: Default::default(),
            agent_model_picker: Default::default(),
            agent_effort_picker: Default::default(),
            agent_details_open: false,
            probe_results: HashMap::new(),
            probe_cancel: None,
            probe_confirm: vec![],
            probe_done: 0,
            probe_ok: 0,
            probe_total: 0,
            probe_status: "",
            agent_setup_pending: false,
            agent_setup_feedback: None,
            archive_query: TextEdit::new(""),
            archive_hits: Vec::new(),
            live_rps: LiveText::new("0.0 req/s"),
            live_tps: LiveText::new("0 tok/s"),

            provider_search: TextEdit::new(""),
            provider_category: ProviderFilterCategory::All,
            selected_provider_id: Some("anthropic".to_string()),
            add_provider_modal: AddProviderModalState::default(),
            last_test_result: None,
            discovered_models: HashMap::new(),
            account_efforts: HashMap::new(),
            quota_generation: 0,
            account_quotas: HashMap::new(),
            account_identities: HashMap::new(),

            scenario_default_edit: TextEdit::new(""),
            scenario_background_edit: TextEdit::new(""),
            scenario_think_edit: TextEdit::new(""),
            scenario_long_ctx_edit: TextEdit::new(""),
            scenario_threshold_edit: TextEdit::new(DEFAULT_LONG_CONTEXT_THRESHOLD.to_string()),
            scenario_web_search_edit: TextEdit::new(""),
            scenario_image_edit: TextEdit::new(""),
            route_sim: RouteSimState::default(),
            rule_name_edit: TextEdit::new(""),
            rule_prefix_edit: TextEdit::new(""),
            rule_target_edit: TextEdit::new(""),

            combo_modal: CreateComboModalState::default(),
            selected_combo_id: None,

            vision_bridge_edit: TextEdit::new(""),
            web_search_provider_edit: TextEdit::new(""),
            web_search_key_edit: TextEdit::new(""),

            log_search: TextEdit::new(""),
            log_status_filter: LogStatusFilter::All,
            logs_paused: false,
            log_inspector_tab: 0,

            create_key_modal: CreateKeyModalState::default(),

            config_editor: TextEdit::new(config_json),
            ccr_import_path: TextEdit::new("~/.claude-code-router/config.json"),
            settings_dirty: false,
            settings_error: None,
            host_edit: TextEdit::new(host),
            port_edit: TextEdit::new(port.to_string()),

            cmd_tx: None,
        };

        state.sync_scenario_edits();
        state
    }

    /// Construct a 100% deterministic, richly populated [`AppState`] for headless `--snap`
    /// visual regression captures and instant offline studio previews.
    ///
    /// Uses canonical provider IDs from [`ProviderRegistry::global()`], all 42 real agents from
    /// [`ur_agents::all_agents()`], realistic 24h timeseries and breakdowns, 18 varied request
    /// logs with full failover traces and payload previews, 7 accounts (including 1 `HalfOpen`
    /// degraded circuit), 3 combos (Priority, CostOptimized, Fusion), CCR scenarios, rules,
    /// API keys, FTS5 archive hits, and a live-computed route simulation.
    pub fn demo_seeded() -> Self {
        let mut state = Self::new();
        let anchor = demo_anchor_time();

        let providers = demo_provider_accounts();
        let scenarios = ScenarioRoutingConfig {
            default: Some("combo:coding-flagship".to_string()),
            background: Some("groq,llama-3.3-70b-versatile".to_string()),
            think: Some("anthropic,claude-opus-4-6(high)".to_string()),
            long_context: Some("gemini,gemini-2.5-pro".to_string()),
            long_context_threshold: DEFAULT_LONG_CONTEXT_THRESHOLD,
            web_search: Some("gemini,gemini-2.5-flash".to_string()),
            image: Some("anthropic,claude-sonnet-4-6".to_string()),
            subagent_tag_enabled: true,
            custom_router_path: None,
        };
        let rules = demo_routing_rules();
        let combos = demo_combos();
        let resilience = ResilienceConfig {
            circuit_breaker_failure_threshold: 5,
            circuit_breaker_reset_secs: 60,
            cooldown_base_secs: 5,
            cooldown_max_secs: 300,
            empty_stream_retry: true,
            token_saver_mode: TokenSaverMode::Rtk,
            pii_redaction_enabled: false,
            prompt_injection_guard: true,
            cache_control_anchoring: true,
        };
        let virtual_models = VirtualModelsConfig {
            vision_bridge_model: Some("anthropic,claude-sonnet-4-6".to_string()),
            web_search_provider: Some("perplexity".to_string()),
            web_search_api_key: None,
            fusion_enabled: true,
            context_archive_enabled: true,
        };
        let (api_key_policies, api_keys) = demo_api_keys(anchor);

        let config = UltimateConfig {
            server: ServerConfig {
                host: DEFAULT_HOST.to_string(),
                port: DEFAULT_PORT,
                enable_web_console: true,
                enable_mcp: true,
                enable_a2a: true,
                ..ServerConfig::default()
            },
            providers,
            scenarios,
            rules,
            combos,
            resilience,
            virtual_models,
            api_keys: api_key_policies,
            ..UltimateConfig::default()
        };

        let health = demo_health_snapshots(anchor);
        let healthy_providers = health
            .iter()
            .filter(|h| h.enabled && h.circuit_state == CircuitState::Closed)
            .count();
        let active_providers = health.iter().filter(|h| h.enabled).count();

        let timeseries = demo_timeseries_24h(anchor);
        let (logs, log_details) = demo_request_logs(anchor);
        let usage = demo_usage_summary(anchor, &timeseries);
        let base_url = format!("http://{DEFAULT_HOST}:{DEFAULT_PORT}");
        let agents = demo_agent_rows(&base_url);
        let archive_hits = demo_archive_hits(anchor);

        state.gateway_running = true;
        state.gateway_host = DEFAULT_HOST.to_string();
        state.gateway_port = DEFAULT_PORT;
        state.status = GatewayStatus {
            running: true,
            version: env!("CARGO_PKG_VERSION").to_string(),
            host: DEFAULT_HOST.to_string(),
            port: DEFAULT_PORT,
            uptime_secs: 4 * 86_400 + 7 * 3_600 + 23 * 60 + 18,
            started_at: anchor - Duration::seconds(4 * 86_400 + 7 * 3_600 + 23 * 60 + 18),
            active_requests: 3,
            total_requests: usage.total_requests,
            active_providers,
            healthy_providers,
            active_profile_id: Some("claude-code".to_string()),
            mcp_enabled: true,
            a2a_enabled: true,
        };

        state.config = config;
        state.config_revision = "rev_demo_9f4c2a18".to_string();
        state.health = health;
        state.usage = usage;
        state.timeseries = timeseries;
        state.selected_log_id = logs.first().map(|l| l.id.clone());
        state.selected_log_detail = state
            .selected_log_id
            .as_deref()
            .and_then(|id| log_details.get(id).cloned());
        state.logs = logs;
        state.log_details = log_details;
        state.api_keys = api_keys;
        state.agents = agents;
        state.selected_agent_id = Some("claude-code".to_string());
        state.archive_query.replace_text("circuit breaker");
        state.archive_hits = archive_hits;
        state.live_rps.set_instant("14.2 req/s");
        state.live_tps.set_instant("38.4k tok/s");

        state.selected_provider_id = Some("anthropic".to_string());
        state.selected_combo_id = Some("combo-coding-flagship".to_string());
        state.last_test_result = Some(AccountTestBanner {
            account_id: "acct-anthropic-main".to_string(),
            ok: true,
            latency_ms: 148,
            message: "HTTP 200 · Anthropic Messages endpoint verified (claude-sonnet-4-6)"
                .to_string(),
        });

        state
            .route_sim
            .model_edit
            .replace_text("claude-sonnet-4-6(high)");
        state.route_sim.prompt_edit.replace_text(
            "Analyze the distributed circuit breaker cooldown architecture and propose failover invariants.",
        );
        state.route_sim.tokens_edit.replace_text("14800");
        state.route_sim.has_thinking = true;
        state.route_sim.has_tools = true;

        state.sync_scenario_edits();
        state.run_local_simulation();
        state
    }

    // ── Command Dispatch & Notifications ────────────────────────────────────

    /// Send an asynchronous [`BackendCommand`] to the background Tokio runtime bridge, if connected.
    pub fn send_cmd(&self, cmd: BackendCommand) {
        if let Some(tx) = &self.cmd_tx
            && let Err(err) = tx.send(cmd)
        {
            tracing::debug!(error = %err, "backend command channel closed");
        }
    }

    /// Push a transient Kumo toast notification onto the toast stack.
    pub fn push_toast(&mut self, title: impl Into<String>, desc: Option<String>, tone: StatusTone) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.saturating_add(1);
        let ttl_secs = match tone {
            StatusTone::Danger | StatusTone::Warning => 5.5,
            _ => 4.2,
        };
        self.toasts.push(ToastMessage {
            id,
            title: title.into(),
            description: desc,
            tone,
            expires_at_secs: self.now_secs + ttl_secs,
        });
        if self.toasts.len() > MAX_ACTIVE_TOASTS {
            let overflow = self.toasts.len() - MAX_ACTIVE_TOASTS;
            self.toasts.drain(0..overflow);
        }
    }

    /// Dismiss a toast by its unique ID.
    pub fn dismiss_toast(&mut self, id: u64) {
        self.toasts.retain(|t| t.id != id);
    }

    /// Remove expired toasts and clear stale clipboard-copy feedback according to `self.now_secs`.
    pub fn prune_expired_toasts(&mut self) {
        let now = self.now_secs;
        self.toasts.retain(|t| t.expires_at_secs > now);
        if self.copied_key.is_some() && self.copied_until_secs <= now {
            self.copied_key = None;
        }
    }

    // ── Shell & Appearance Helpers ──────────────────────────────────────────

    /// Resolve effective Dark Mode appearance from `theme_override` and the OS appearance.
    pub const fn is_dark(&self, system_dark: bool) -> bool {
        match self.theme_override {
            Some(forced) => forced,
            None => system_dark,
        }
    }

    /// Canonical HTTP base URL of the embedded gateway (`http://<host>:<port>`).
    pub fn gateway_base_url(&self) -> String {
        format!("http://{}:{}", self.gateway_host, self.gateway_port)
    }

    /// Record transient "Copied" feedback for a specific UI button key (for 1.8 seconds).
    pub fn mark_copied(&mut self, key: impl Into<String>) {
        self.copied_key = Some(key.into());
        self.copied_until_secs = self.now_secs + 1.8;
    }

    /// Returns `true` while the copy confirmation state is active for `key`.
    pub fn is_copied(&self, key: &str) -> bool {
        self.copied_key.as_deref() == Some(key) && self.now_secs < self.copied_until_secs
    }

    // ── Config & Form Synchronization ───────────────────────────────────────

    /// Replace the live [`UltimateConfig`] snapshot and sync all dependent editor buffers.
    pub fn apply_gateway_config(&mut self, config: UltimateConfig, revision: String) {
        self.gateway_host = config.server.host.clone();
        self.gateway_port = config.server.port;
        for old in &self.config.providers {
            if !config.providers.iter().any(|new| {
                new.id == old.id
                    && new.provider_id == old.provider_id
                    && new.api_key == old.api_key
                    && new.oauth_access_token == old.oauth_access_token
                    && crate::quota::supported(new)
            }) {
                self.account_quotas.remove(&old.id);
                self.account_identities.remove(&old.id);
            }
        }
        self.config = config;
        self.config_revision = revision;
        self.settings_dirty = false;
        self.settings_error = None;
        self.sync_scenario_edits();
    }

    /// Synchronize scenario, virtual-model, server, and JSON editor `TextEdit` fields from `self.config`.
    pub fn sync_scenario_edits(&mut self) {
        let sc = &self.config.scenarios;
        self.scenario_default_edit
            .replace_text(sc.default.clone().unwrap_or_default());
        self.scenario_background_edit
            .replace_text(sc.background.clone().unwrap_or_default());
        self.scenario_think_edit
            .replace_text(sc.think.clone().unwrap_or_default());
        self.scenario_long_ctx_edit
            .replace_text(sc.long_context.clone().unwrap_or_default());
        self.scenario_threshold_edit
            .replace_text(sc.long_context_threshold.to_string());
        self.scenario_web_search_edit
            .replace_text(sc.web_search.clone().unwrap_or_default());
        self.scenario_image_edit
            .replace_text(sc.image.clone().unwrap_or_default());

        self.vision_bridge_edit.replace_text(
            self.config
                .virtual_models
                .vision_bridge_model
                .clone()
                .unwrap_or_default(),
        );
        self.web_search_provider_edit.replace_text(
            self.config
                .virtual_models
                .web_search_provider
                .clone()
                .unwrap_or_default(),
        );
        self.web_search_key_edit.replace_text(
            self.config
                .virtual_models
                .web_search_api_key
                .clone()
                .unwrap_or_default(),
        );

        self.host_edit.replace_text(self.config.server.host.clone());
        self.port_edit
            .replace_text(self.config.server.port.to_string());

        if !self.settings_dirty
            && let Ok(pretty) = serde_json::to_string_pretty(&self.config)
        {
            self.config_editor.replace_text(pretty);
        }
    }

    /// Construct a [`ScenarioRoutingConfig`] from the current Routing view `TextEdit` inputs.
    pub fn scenarios_from_edits(&self) -> ScenarioRoutingConfig {
        let threshold = self
            .scenario_threshold_edit
            .text
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(self.config.scenarios.long_context_threshold);

        ScenarioRoutingConfig {
            default: non_empty_trimmed(&self.scenario_default_edit.text),
            background: non_empty_trimmed(&self.scenario_background_edit.text),
            think: non_empty_trimmed(&self.scenario_think_edit.text),
            long_context: non_empty_trimmed(&self.scenario_long_ctx_edit.text),
            long_context_threshold: threshold,
            web_search: non_empty_trimmed(&self.scenario_web_search_edit.text),
            image: non_empty_trimmed(&self.scenario_image_edit.text),
            subagent_tag_enabled: self.config.scenarios.subagent_tag_enabled,
            custom_router_path: self.config.scenarios.custom_router_path.clone(),
        }
    }

    // ── Catalog & View Filtering Helpers ────────────────────────────────────

    /// Canonical IDs of providers that have at least one configured account in `self.config.providers`.
    fn configured_provider_id_set(&self) -> HashSet<String> {
        let registry = ProviderRegistry::global();
        self.config
            .providers
            .iter()
            .map(|acct| {
                registry
                    .resolve_canonical_id(&acct.provider_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| acct.provider_id.trim().to_ascii_lowercase())
            })
            .collect()
    }

    /// Returns `true` if `provider_id` (or an alias) has at least one configured account.
    pub fn is_provider_configured(&self, provider_id: &str) -> bool {
        let registry = ProviderRegistry::global();
        let needle = registry
            .resolve_canonical_id(provider_id)
            .unwrap_or(provider_id);
        self.config.providers.iter().any(|acct| {
            let acct_canon = registry
                .resolve_canonical_id(&acct.provider_id)
                .unwrap_or(acct.provider_id.as_str());
            acct_canon.eq_ignore_ascii_case(needle)
        })
    }

    /// Return all configured [`ProviderAccountConfig`]s matching `provider_id` (alias-aware).
    pub fn accounts_for_provider(&self, provider_id: &str) -> Vec<&ProviderAccountConfig> {
        let registry = ProviderRegistry::global();
        let needle = registry
            .resolve_canonical_id(provider_id)
            .unwrap_or(provider_id);
        self.config
            .providers
            .iter()
            .filter(|acct| {
                let acct_canon = registry
                    .resolve_canonical_id(&acct.provider_id)
                    .unwrap_or(acct.provider_id.as_str());
                acct_canon.eq_ignore_ascii_case(needle)
            })
            .collect()
    }

    /// Filter the full 574-provider [`ProviderRegistry::global()`] catalog using the current
    /// search query (`provider_search`) and category pill (`provider_category`).
    ///
    /// When `provider_search` is empty and viewing `All`, configured providers are floated to the
    /// top while preserving deterministic catalog order within each group.
    pub fn filtered_providers(&self) -> Vec<&'static ProviderSpec> {
        let registry = ProviderRegistry::global();
        let configured = self.configured_provider_id_set();
        let query = self.provider_search.text.trim();

        if query.is_empty() {
            let mut list: Vec<&'static ProviderSpec> = registry
                .all()
                .iter()
                .filter(|spec| {
                    self.provider_category
                        .matches(spec, configured.contains(spec.id.as_str()))
                })
                .collect();

            if self.provider_category == ProviderFilterCategory::All && !configured.is_empty() {
                list.sort_by_key(|spec| !configured.contains(spec.id.as_str()));
            }
            list
        } else {
            registry
                .search(query, None, None, false)
                .into_iter()
                .filter(|spec| {
                    self.provider_category
                        .matches(spec, configured.contains(spec.id.as_str()))
                })
                .collect()
        }
    }

    /// Count how many providers from the 574-provider catalog belong to `category`.
    pub fn category_count(&self, category: ProviderFilterCategory) -> usize {
        let configured = self.configured_provider_id_set();
        ProviderRegistry::global()
            .all()
            .iter()
            .filter(|spec| category.matches(spec, configured.contains(spec.id.as_str())))
            .count()
    }

    pub fn select_agent(&mut self, id: &str) {
        if self.selected_agent_id.as_deref() != Some(id) {
            if let Some(previous) = self.selected_agent_id.replace(id.to_string()) {
                self.agent_drafts
                    .insert(previous, self.agent_model_selection.clone());
            }
            self.agent_model_selection = self
                .agent_drafts
                .get(id)
                .cloned()
                .or_else(|| {
                    self.saved_agent_target(id)
                        .and_then(AgentModelSelection::from_target)
                })
                .unwrap_or_else(|| self.last_saved_agent_model.clone());
            self.agent_provider_picker = Default::default();
            self.agent_model_picker = Default::default();
            self.agent_effort_picker = Default::default();
            self.agent_details_open = false;
            self.agent_setup_feedback = None;
        }
    }

    pub fn saved_agent_target(&self, id: &str) -> Option<&str> {
        let row = self
            .agents
            .iter()
            .find(|row| row.spec.id == id && row.configured_for_ur)?;
        row.detected_model
            .as_deref()
            .filter(|m| !m.starts_with("ur-live-"))
            .or_else(|| self.saved_agent_targets.get(id).map(String::as_str))
    }

    /// Restore the saved setup after the first gateway snapshot (or a rescan) arrives.
    /// A fresh desktop process starts with empty pickers; without this it keeps showing
    /// placeholders even though the agent is already configured for Ultimate Router.
    pub fn hydrate_agent_selection(&mut self, last_saved_target: Option<&str>) {
        if self.last_saved_agent_model.is_empty()
            && let Some(selection) = last_saved_target.and_then(AgentModelSelection::from_target)
        {
            self.last_saved_agent_model = selection;
        }
        if self.selected_agent_id.is_none() {
            if let Some(id) = self
                .filtered_agents()
                .first()
                .map(|row| row.spec.id.to_string())
            {
                self.select_agent(&id);
            }
        } else if let Some(id) = self.selected_agent_id.clone()
            && !self.agent_drafts.contains_key(&id)
            && self.agent_model_selection.is_empty()
            && let Some(selection) = self
                .saved_agent_target(&id)
                .and_then(AgentModelSelection::from_target)
        {
            self.agent_model_selection = selection;
        }
        if self.last_saved_agent_model.is_empty() {
            let target = self
                .selected_agent_id
                .as_deref()
                .and_then(|id| self.saved_agent_target(id))
                .map(str::to_string);
            if let Some(selection) = target.as_deref().and_then(AgentModelSelection::from_target) {
                self.last_saved_agent_model = selection;
            }
        }
    }

    pub fn start_model_probes(&mut self) {
        if self.probe_cancel.is_some() || self.probe_confirm.is_empty() {
            return;
        }
        let targets = std::mem::take(&mut self.probe_confirm);
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.probe_total = targets.len();
        self.probe_ok = 0;
        self.probe_done = 0;
        self.probe_results.clear();
        self.probe_status = "Testing";
        self.probe_cancel = Some(cancel.clone());
        self.send_cmd(BackendCommand::ProbeModels { targets, cancel });
    }

    pub fn remember_saved_agent_model(&mut self, target: &str) {
        if let Some((provider, model)) = target.split_once('/') {
            self.last_saved_agent_model = AgentModelSelection {
                provider_id: Some(provider.to_string()),
                model_id: Some(model.to_string()),
            };
        }
    }

    pub fn setup_agent_model(&mut self, id: &'static str, model: &str, dry_run: bool) {
        self.setup_agent_route(id, model, dry_run, false);
    }

    pub fn setup_agent_route(&mut self, id: &'static str, model: &str, dry_run: bool, live: bool) {
        if self.agent_setup_pending {
            return;
        }
        let changes = if live {
            Default::default()
        } else {
            self.model_changes.get(id).cloned().unwrap_or_default()
        };
        let cmd = BackendCommand::SetupAgent {
            changes,
            live,
            agent_id: id.to_string(),
            dry_run,
            model: Some(model.to_string()),
        };
        if self.cmd_tx.as_ref().is_some_and(|tx| tx.send(cmd).is_ok()) {
            self.agent_setup_pending = true;
            self.agent_setup_feedback = None;
        } else {
            self.push_toast("Agent setup is unavailable", None, StatusTone::Danger);
        }
    }

    /// Filter coding agents by `self.agent_filter`, surfacing configured and installed tools first.
    pub fn filtered_agents(&self) -> Vec<&AgentRowView> {
        let q = self.agent_filter.text.trim().to_ascii_lowercase();
        let mut rows: Vec<&AgentRowView> = self
            .agents
            .iter()
            .filter(|row| {
                if q.is_empty() {
                    return true;
                }
                row.spec.id.to_ascii_lowercase().contains(&q)
                    || row.spec.name.to_ascii_lowercase().contains(&q)
                    || row.spec.description.to_ascii_lowercase().contains(&q)
                    || row
                        .spec
                        .category
                        .display_name()
                        .to_ascii_lowercase()
                        .contains(&q)
            })
            .collect();

        if q.is_empty() {
            rows.sort_by_key(|row| (!row.configured_for_ur, !row.installed));
        }
        rows
    }

    /// Filter recent request logs using `self.log_status_filter` and `self.log_search`.
    pub fn filtered_logs(&self) -> Vec<&RequestLogEntry> {
        let q = self.log_search.text.trim().to_ascii_lowercase();
        self.logs
            .iter()
            .filter(|entry| self.log_status_filter.matches(entry.status_code))
            .filter(|entry| {
                if q.is_empty() {
                    return true;
                }
                entry.id.to_ascii_lowercase().contains(&q)
                    || entry.provider_id.to_ascii_lowercase().contains(&q)
                    || entry.requested_model.to_ascii_lowercase().contains(&q)
                    || entry.resolved_model.to_ascii_lowercase().contains(&q)
                    || entry.path.to_ascii_lowercase().contains(&q)
                    || entry
                        .scenario
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                    || entry
                        .error
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    /// Select a request log row and hydrate `selected_log_detail` for the split Inspector pane.
    pub fn select_log(&mut self, log_id: impl Into<String>) {
        let id = log_id.into();
        self.selected_log_id = Some(id.clone());
        if let Some(detail) = self.log_details.get(&id) {
            self.selected_log_detail = Some(detail.clone());
        } else if let Some(entry) = self.logs.iter().find(|l| l.id == id).cloned() {
            self.selected_log_detail = Some(RequestLogDetail {
                entry,
                request_preview: None,
                response_preview: None,
            });
        } else {
            self.selected_log_detail = None;
        }
    }

    // ── Synchronous Zero-Network Live Route Simulation ──────────────────────

    /// Execute the real [`ur_routing::RoutingEngine::simulate`] synchronously against the current
    /// `self.config` and `self.route_sim` inputs, updating `self.route_sim.last_decision`.
    ///
    /// Performs zero network I/O and zero mutation to gateway routing counters.
    pub fn run_local_simulation(&mut self) {
        let engine = RoutingEngine::new(self.config.resilience.clone());
        let input = self.route_sim.to_route_input();
        let decision = engine.simulate(&input, &self.config);
        self.route_sim.last_decision = Some(SimulatedRouteView::from_decision(&decision));
    }

    // ── Command Palette (`⌘K`) Search Index ─────────────────────────────────

    /// Build the filtered, ranked list of actions for the `⌘K` Command Palette.
    pub fn command_palette_items(&self) -> Vec<PaletteAction> {
        let q = self.palette_query.text.trim().to_ascii_lowercase();
        let mut items = Vec::with_capacity(32);

        // 1. All 10 Studio Views
        for &page in NavPage::ALL {
            items.push(PaletteAction {
                id: format!("nav:{}", page.id()),
                title: format!("Go to {}", page.title()),
                subtitle: page.subtitle().to_string(),
                category: page.section(),
                shortcut: Some(page.shortcut_label()),
                kind: PaletteActionKind::Navigate(page),
            });
        }

        // 2. High-frequency Gateway & Shell Actions
        items.push(PaletteAction {
            id: "act:toggle-gateway".to_string(),
            title: if self.gateway_running {
                "Stop Embedded Gateway".to_string()
            } else {
                "Start Embedded Gateway".to_string()
            },
            subtitle: format!("Endpoint {}", self.gateway_base_url()),
            category: "Actions",
            shortcut: None,
            kind: PaletteActionKind::ToggleGateway,
        });
        items.push(PaletteAction {
            id: "act:refresh".to_string(),
            title: "Refresh Gateway Telemetry".to_string(),
            subtitle: "Reload health, usage, logs, keys, and agent detection".to_string(),
            category: "Actions",
            shortcut: Some("⌘R"),
            kind: PaletteActionKind::RefreshAll,
        });
        items.push(PaletteAction {
            id: "act:discover-local".to_string(),
            title: "Discover Local Providers & Env Keys".to_string(),
            subtitle: "Probe Ollama, LM Studio, vLLM, and environment credentials".to_string(),
            category: "Actions",
            shortcut: None,
            kind: PaletteActionKind::DiscoverLocalProviders,
        });
        items.push(PaletteAction {
            id: "act:toggle-theme".to_string(),
            title: "Toggle Light / Dark Appearance".to_string(),
            subtitle: "Switch between Cloudflare Kumo Light and Dark tokens".to_string(),
            category: "Actions",
            shortcut: Some("⌘⇧D"),
            kind: PaletteActionKind::ToggleTheme,
        });
        items.push(PaletteAction {
            id: "act:new-combo".to_string(),
            title: "Create Routing Combo".to_string(),
            subtitle: "Configure fallback, weighted, cost-optimized, or fusion combo".to_string(),
            category: "Actions",
            shortcut: None,
            kind: PaletteActionKind::OpenNewCombo,
        });
        items.push(PaletteAction {
            id: "act:new-key".to_string(),
            title: "Issue Client API Key".to_string(),
            subtitle: "Generate scoped gateway credential with RPM & budget limits".to_string(),
            category: "Actions",
            shortcut: None,
            kind: PaletteActionKind::OpenNewApiKey,
        });

        // 3. Built-in Routing Presets (filtered or surfaced when searching)
        for preset in builtin_presets() {
            items.push(PaletteAction {
                id: format!("preset:{}", preset.id),
                title: format!("Apply Preset: {}", preset.name),
                subtitle: preset.description,
                category: "Presets",
                shortcut: None,
                kind: PaletteActionKind::ApplyPreset(preset.id),
            });
        }

        // 4. Live Catalog Provider & Agent Matches when the user types a query
        if !q.is_empty() {
            for spec in ProviderRegistry::global()
                .search(&q, None, None, false)
                .into_iter()
                .take(6)
            {
                items.push(PaletteAction {
                    id: format!("provider:{}", spec.id),
                    title: format!("Configure {}", spec.name),
                    subtitle: format!(
                        "{} · {} · {}",
                        spec.id,
                        spec.category.as_str(),
                        spec.wire_format.as_str()
                    ),
                    category: "Providers",
                    shortcut: None,
                    kind: PaletteActionKind::OpenAddProvider(spec.id.clone()),
                });
            }

            for row in self
                .agents
                .iter()
                .filter(|row| {
                    row.spec.id.to_ascii_lowercase().contains(&q)
                        || row.spec.name.to_ascii_lowercase().contains(&q)
                })
                .take(5)
            {
                items.push(PaletteAction {
                    id: format!("agent:{}", row.spec.id),
                    title: format!("Agent Setup: {}", row.spec.name),
                    subtitle: row.spec.description.to_string(),
                    category: "Agents",
                    shortcut: None,
                    kind: PaletteActionKind::SelectAgent(row.spec.id.to_string()),
                });
            }
        }

        if q.is_empty() {
            items.truncate(18);
            return items;
        }

        items
            .into_iter()
            .filter(|item| {
                item.title.to_ascii_lowercase().contains(&q)
                    || item.subtitle.to_ascii_lowercase().contains(&q)
                    || item.category.to_ascii_lowercase().contains(&q)
            })
            .take(18)
            .collect()
    }
}

// ── Shared Formatting Helpers for Views ────────────────────────────────────────

/// Format a token count compactly for tabular KPI readouts (`"1.42M"`, `"38.4k"`, `"840"`).
pub fn format_tokens_compact(tokens: u64) -> String {
    if tokens >= 1_000_000_000 {
        format!("{:.2}B", tokens as f64 / 1_000_000_000.0)
    } else if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Format a USD spend value with adaptive precision (`"$0.0042"`, `"$1.84"`, `"$42.10"`).
pub fn format_cost_usd(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        "$0.00".to_string()
    } else if usd < 0.01 {
        format!("${usd:.4}")
    } else if usd < 1.0 {
        format!("${usd:.3}")
    } else {
        format!("${usd:.2}")
    }
}

pub(crate) fn format_u64_commas(n: u64) -> String {
    let raw = n.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (idx, ch) in raw.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn slugify_id(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_end_matches('-');
    if trimmed.is_empty() {
        "custom".to_string()
    } else {
        trimmed.to_string()
    }
}

fn empty_gateway_status(host: &str, port: u16, now: DateTime<Utc>) -> GatewayStatus {
    GatewayStatus {
        running: false,
        version: env!("CARGO_PKG_VERSION").to_string(),
        host: host.to_string(),
        port,
        uptime_secs: 0,
        started_at: now,
        active_requests: 0,
        total_requests: 0,
        active_providers: 0,
        healthy_providers: 0,
        active_profile_id: None,
        mcp_enabled: true,
        a2a_enabled: false,
    }
}

fn empty_usage_summary(now: DateTime<Utc>) -> UsageSummary {
    UsageSummary {
        period_start: now - Duration::hours(24),
        period_end: now,
        total_requests: 0,
        successful_requests: 0,
        failed_requests: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cache_read_tokens: 0,
        total_cache_write_tokens: 0,
        total_reasoning_tokens: 0,
        total_tokens: 0,
        total_cost_usd: 0.0,
        avg_latency_ms: 0.0,
        by_provider: Default::default(),
        by_model: Default::default(),
    }
}

fn fallback_agent_snippet(spec: &AgentSpec, base_url: &str) -> AgentConfigSnippet {
    AgentConfigSnippet {
        agent_id: spec.id.to_string(),
        agent_name: spec.name.to_string(),
        format: ur_agents::ConfigFormat::ManualGuide,
        target_path: spec.config_path_template.map(str::to_string),
        shell_exports: format!("export OPENAI_BASE_URL='{base_url}/v1'"),
        launch_command: spec.launch_command.map(str::to_string),
        config_preview: format!("Base URL: {base_url}/v1"),
        env_vars: Default::default(),
        instructions: spec.setup_instructions.to_string(),
    }
}

fn build_default_agent_rows(base_url: &str, api_key: &str) -> Vec<AgentRowView> {
    all_agents()
        .iter()
        .map(|spec| AgentRowView::from_spec(spec, base_url, api_key))
        .collect()
}

// ── 6. Deterministic Demo Seed Builders ────────────────────────────────────────

fn demo_anchor_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 4, 12, 18, 30, 0)
        .single()
        .expect("valid fixed demo timestamp")
}

fn demo_provider_accounts() -> Vec<ProviderAccountConfig> {
    vec![
        ProviderAccountConfig {
            id: "acct-anthropic-main".to_string(),
            provider_id: "anthropic".to_string(),
            label: "Anthropic Production".to_string(),
            enabled: true,
            priority: 10,
            weight: 4,
            api_key: Some("sk-ant-api03-••••••••4f9a".to_string()),
            models: vec![
                "claude-sonnet-4-6".to_string(),
                "claude-opus-4-6".to_string(),
                "claude-haiku-4-5".to_string(),
            ],
            quota_rpm: Some(120),
            quota_tpm: Some(400_000),
            daily_budget_usd: Some(50.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-openai-main".to_string(),
            provider_id: "openai".to_string(),
            label: "OpenAI Enterprise".to_string(),
            enabled: true,
            priority: 20,
            weight: 3,
            api_key: Some("sk-proj-••••••••9c2e".to_string()),
            models: vec![
                "gpt-5-codex".to_string(),
                "gpt-5".to_string(),
                "o3".to_string(),
                "gpt-4.1-mini".to_string(),
            ],
            quota_rpm: Some(200),
            quota_tpm: Some(800_000),
            daily_budget_usd: Some(40.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-deepseek-api".to_string(),
            provider_id: "deepseek".to_string(),
            label: "DeepSeek Direct".to_string(),
            enabled: true,
            priority: 30,
            weight: 2,
            api_key: Some("sk-ds-••••••••7b11".to_string()),
            models: vec!["deepseek-chat".to_string(), "deepseek-reasoner".to_string()],
            quota_rpm: Some(100),
            quota_tpm: Some(500_000),
            daily_budget_usd: Some(15.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-gemini-studio".to_string(),
            provider_id: "gemini".to_string(),
            label: "Google Gemini Studio".to_string(),
            enabled: true,
            priority: 35,
            weight: 2,
            api_key: Some("AIzaSy••••••••2d8k".to_string()),
            models: vec!["gemini-2.5-pro".to_string(), "gemini-2.5-flash".to_string()],
            quota_rpm: Some(60),
            quota_tpm: Some(1_000_000),
            daily_budget_usd: Some(20.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-openrouter-pool".to_string(),
            provider_id: "openrouter".to_string(),
            label: "OpenRouter Failover Pool".to_string(),
            enabled: true,
            priority: 50,
            weight: 2,
            api_key: Some("sk-or-v1-••••••••6a01".to_string()),
            models: vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "google/gemini-2.5-pro".to_string(),
                "deepseek/deepseek-r1".to_string(),
            ],
            quota_rpm: Some(120),
            quota_tpm: Some(500_000),
            daily_budget_usd: Some(25.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-groq-fast".to_string(),
            provider_id: "groq".to_string(),
            label: "Groq LPU Fast".to_string(),
            enabled: true,
            priority: 40,
            weight: 2,
            api_key: Some("gsk_••••••••3e7m".to_string()),
            models: vec![
                "llama-3.3-70b-versatile".to_string(),
                "qwen-qwq-32b".to_string(),
            ],
            quota_rpm: Some(300),
            quota_tpm: Some(600_000),
            daily_budget_usd: Some(10.0),
            ..ProviderAccountConfig::default()
        },
        ProviderAccountConfig {
            id: "acct-ollama-local".to_string(),
            provider_id: "ollama-local".to_string(),
            label: "Ollama Local (M4 Max)".to_string(),
            enabled: true,
            priority: 60,
            weight: 1,
            base_url_override: Some("http://127.0.0.1:11434".to_string()),
            models: vec![
                "qwen2.5-coder:32b".to_string(),
                "deepseek-r1:32b".to_string(),
                "llama3.3:70b".to_string(),
            ],
            ..ProviderAccountConfig::default()
        },
    ]
}

fn demo_combos() -> Vec<ComboConfig> {
    vec![
        ComboConfig {
            id: "combo-coding-flagship".to_string(),
            name: "coding-flagship".to_string(),
            strategy: ComboStrategy::Priority,
            targets: vec![
                ComboTarget {
                    target: "anthropic,claude-sonnet-4-6".to_string(),
                    account_id: Some("acct-anthropic-main".to_string()),
                    model: Some("claude-sonnet-4-6".to_string()),
                    weight: 4,
                    priority: 10,
                    enabled: true,
                    role: Some("primary".to_string()),
                },
                ComboTarget {
                    target: "openai,gpt-5-codex".to_string(),
                    account_id: Some("acct-openai-main".to_string()),
                    model: Some("gpt-5-codex".to_string()),
                    weight: 3,
                    priority: 20,
                    enabled: true,
                    role: Some("fallback-1".to_string()),
                },
                ComboTarget {
                    target: "openrouter,anthropic/claude-sonnet-4-6".to_string(),
                    account_id: Some("acct-openrouter-pool".to_string()),
                    model: Some("anthropic/claude-sonnet-4-6".to_string()),
                    weight: 2,
                    priority: 30,
                    enabled: true,
                    role: Some("fallback-2".to_string()),
                },
            ],
            judge_model: None,
            sticky_limit: 5,
            max_retries: 3,
            enabled: true,
        },
        ComboConfig {
            id: "combo-cost-smart".to_string(),
            name: "cost-smart".to_string(),
            strategy: ComboStrategy::CostOptimized,
            targets: vec![
                ComboTarget {
                    target: "deepseek,deepseek-chat".to_string(),
                    account_id: Some("acct-deepseek-api".to_string()),
                    model: Some("deepseek-chat".to_string()),
                    weight: 3,
                    priority: 10,
                    enabled: true,
                    role: None,
                },
                ComboTarget {
                    target: "groq,llama-3.3-70b-versatile".to_string(),
                    account_id: Some("acct-groq-fast".to_string()),
                    model: Some("llama-3.3-70b-versatile".to_string()),
                    weight: 2,
                    priority: 20,
                    enabled: true,
                    role: None,
                },
                ComboTarget {
                    target: "gemini,gemini-2.5-flash".to_string(),
                    account_id: Some("acct-gemini-studio".to_string()),
                    model: Some("gemini-2.5-flash".to_string()),
                    weight: 2,
                    priority: 30,
                    enabled: true,
                    role: None,
                },
                ComboTarget {
                    target: "ollama-local,qwen2.5-coder:32b".to_string(),
                    account_id: Some("acct-ollama-local".to_string()),
                    model: Some("qwen2.5-coder:32b".to_string()),
                    weight: 1,
                    priority: 40,
                    enabled: true,
                    role: None,
                },
            ],
            judge_model: None,
            sticky_limit: 0,
            max_retries: 2,
            enabled: true,
        },
        ComboConfig {
            id: "combo-consensus-panel".to_string(),
            name: "consensus-panel".to_string(),
            strategy: ComboStrategy::Fusion,
            targets: vec![
                ComboTarget {
                    target: "anthropic,claude-opus-4-6(high)".to_string(),
                    account_id: Some("acct-anthropic-main".to_string()),
                    model: Some("claude-opus-4-6".to_string()),
                    weight: 1,
                    priority: 10,
                    enabled: true,
                    role: Some("architect".to_string()),
                },
                ComboTarget {
                    target: "openai,o3(high)".to_string(),
                    account_id: Some("acct-openai-main".to_string()),
                    model: Some("o3".to_string()),
                    weight: 1,
                    priority: 20,
                    enabled: true,
                    role: Some("verifier".to_string()),
                },
                ComboTarget {
                    target: "gemini,gemini-2.5-pro(high)".to_string(),
                    account_id: Some("acct-gemini-studio".to_string()),
                    model: Some("gemini-2.5-pro".to_string()),
                    weight: 1,
                    priority: 30,
                    enabled: true,
                    role: Some("reviewer".to_string()),
                },
            ],
            judge_model: Some("anthropic,claude-opus-4-6".to_string()),
            sticky_limit: 0,
            max_retries: 2,
            enabled: true,
        },
    ]
}

fn demo_routing_rules() -> Vec<RoutingRule> {
    vec![
        RoutingRule {
            id: "rule-fast-background".to_string(),
            name: "Fast Haiku Background Offload".to_string(),
            enabled: true,
            priority: 10,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: Vec::new(),
            model_prefix: Some("claude-3-5-haiku".to_string()),
            script: None,
            target: "groq,llama-3.3-70b-versatile".to_string(),
            fallback_targets: vec!["deepseek,deepseek-chat".to_string()],
            rewrite_ops: Vec::new(),
        },
        RoutingRule {
            id: "rule-arch-thinking".to_string(),
            name: "Architecture Deep Thinking Escalation".to_string(),
            enabled: true,
            priority: 20,
            match_kind: RuleMatchKind::Condition,
            conditions: vec![RuleCondition {
                field: "prompt".to_string(),
                operator: RuleOperator::Contains,
                value: serde_json::json!("architecture"),
                case_insensitive: true,
            }],
            model_prefix: None,
            script: None,
            target: "anthropic,claude-opus-4-6(high)".to_string(),
            fallback_targets: vec!["openai,o3(high)".to_string()],
            rewrite_ops: vec![RewriteOp::SetThinking {
                enabled: true,
                budget_tokens: Some(16_384),
                effort: Some("high".to_string()),
            }],
        },
        RoutingRule {
            id: "rule-local-private".to_string(),
            name: "Local Air-Gapped Prefix".to_string(),
            enabled: true,
            priority: 30,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: Vec::new(),
            model_prefix: Some("local/".to_string()),
            script: None,
            target: "ollama-local,qwen2.5-coder:32b".to_string(),
            fallback_targets: Vec::new(),
            rewrite_ops: Vec::new(),
        },
    ]
}

fn demo_health_snapshots(anchor: DateTime<Utc>) -> Vec<ProviderHealthSnapshot> {
    vec![
        ProviderHealthSnapshot {
            account_id: "acct-anthropic-main".to_string(),
            provider_id: "anthropic".to_string(),
            label: "Anthropic Production".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(8)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(412.0),
            requests_last_minute: 28,
            tokens_last_minute: 142_600,
            daily_spend_usd: 18.42,
            quota_remaining_pct: Some(64.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-openai-main".to_string(),
            provider_id: "openai".to_string(),
            label: "OpenAI Enterprise".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(14)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(368.0),
            requests_last_minute: 22,
            tokens_last_minute: 118_400,
            daily_spend_usd: 14.85,
            quota_remaining_pct: Some(72.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-deepseek-api".to_string(),
            provider_id: "deepseek".to_string(),
            label: "DeepSeek Direct".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(21)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(524.0),
            requests_last_minute: 15,
            tokens_last_minute: 84_200,
            daily_spend_usd: 2.14,
            quota_remaining_pct: Some(86.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-gemini-studio".to_string(),
            provider_id: "gemini".to_string(),
            label: "Google Gemini Studio".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(35)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(486.0),
            requests_last_minute: 9,
            tokens_last_minute: 215_000,
            daily_spend_usd: 4.32,
            quota_remaining_pct: Some(78.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-openrouter-pool".to_string(),
            provider_id: "openrouter".to_string(),
            label: "OpenRouter Failover Pool".to_string(),
            enabled: true,
            circuit_state: CircuitState::HalfOpen,
            consecutive_failures: 2,
            cooldown_until: Some(anchor + Duration::seconds(22)),
            last_success_at: Some(anchor - Duration::minutes(9)),
            last_failure_at: Some(anchor - Duration::seconds(38)),
            last_error: Some(
                "HTTP 429 upstream rate limit — probing half-open recovery".to_string(),
            ),
            avg_latency_ms: Some(892.0),
            requests_last_minute: 4,
            tokens_last_minute: 19_500,
            daily_spend_usd: 3.18,
            quota_remaining_pct: Some(18.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-groq-fast".to_string(),
            provider_id: "groq".to_string(),
            label: "Groq LPU Fast".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(5)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(118.0),
            requests_last_minute: 34,
            tokens_last_minute: 62_100,
            daily_spend_usd: 0.78,
            quota_remaining_pct: Some(91.0),
        },
        ProviderHealthSnapshot {
            account_id: "acct-ollama-local".to_string(),
            provider_id: "ollama-local".to_string(),
            label: "Ollama Local (M4 Max)".to_string(),
            enabled: true,
            circuit_state: CircuitState::Closed,
            consecutive_failures: 0,
            cooldown_until: None,
            last_success_at: Some(anchor - Duration::seconds(44)),
            last_failure_at: None,
            last_error: None,
            avg_latency_ms: Some(246.0),
            requests_last_minute: 6,
            tokens_last_minute: 28_900,
            daily_spend_usd: 0.0,
            quota_remaining_pct: Some(100.0),
        },
    ]
}

fn demo_timeseries_24h(anchor: DateTime<Utc>) -> Vec<TimeseriesPoint> {
    // 24 deterministic hourly buckets showing a realistic developer workday ramp.
    const PROFILE: &[(u64, u64, u64, u64, f64, f64)] = &[
        // (requests, errors, input_toks, output_toks, cost_usd, avg_latency_ms)
        (42, 0, 128_000, 34_000, 0.44, 340.0),
        (36, 0, 110_000, 29_000, 0.38, 325.0),
        (28, 1, 86_000, 22_000, 0.29, 355.0),
        (24, 0, 72_000, 19_000, 0.25, 310.0),
        (21, 0, 64_000, 17_000, 0.22, 305.0),
        (31, 0, 95_000, 26_000, 0.33, 322.0),
        (54, 1, 168_000, 44_000, 0.59, 348.0),
        (88, 1, 286_000, 74_000, 1.03, 362.0),
        (142, 2, 468_000, 121_000, 1.69, 390.0),
        (196, 2, 654_000, 168_000, 2.37, 412.0),
        (238, 3, 792_000, 204_000, 2.86, 428.0),
        (264, 2, 884_000, 228_000, 3.18, 418.0),
        (215, 2, 718_000, 186_000, 2.59, 402.0),
        (248, 3, 828_000, 214_000, 2.97, 425.0),
        (289, 4, 964_000, 249_000, 3.47, 446.0),
        (312, 3, 1_042_000, 268_000, 3.76, 438.0),
        (294, 4, 982_000, 252_000, 3.54, 452.0),
        (268, 2, 894_000, 230_000, 3.23, 422.0),
        (224, 3, 746_000, 192_000, 2.70, 415.0),
        (178, 1, 592_000, 152_000, 2.15, 396.0),
        (146, 2, 484_000, 124_000, 1.75, 388.0),
        (118, 1, 392_000, 101_000, 1.41, 376.0),
        (94, 1, 312_000, 81_000, 1.13, 364.0),
        (118, 2, 372_000, 96_000, 1.36, 382.0),
    ];

    PROFILE
        .iter()
        .enumerate()
        .map(
            |(i, &(requests, errors, input_tokens, output_tokens, cost_usd, avg_latency_ms))| {
                let bucket_start = anchor - Duration::hours((23 - i) as i64);
                TimeseriesPoint {
                    bucket_start,
                    label: bucket_start.format("%H:00").to_string(),
                    requests,
                    errors,
                    input_tokens,
                    output_tokens,
                    total_tokens: input_tokens + output_tokens,
                    cost_usd,
                    avg_latency_ms,
                }
            },
        )
        .collect()
}

fn demo_usage_summary(anchor: DateTime<Utc>, ts: &[TimeseriesPoint]) -> UsageSummary {
    let total_requests: u64 = ts.iter().map(|p| p.requests).sum();
    let failed_requests: u64 = ts.iter().map(|p| p.errors).sum();
    let successful_requests = total_requests.saturating_sub(failed_requests);
    let total_input_tokens: u64 = ts.iter().map(|p| p.input_tokens).sum();
    let total_output_tokens: u64 = ts.iter().map(|p| p.output_tokens).sum();
    let total_cache_read_tokens = (total_input_tokens as f64 * 0.44) as u64;
    let total_cache_write_tokens = (total_input_tokens as f64 * 0.08) as u64;
    let total_reasoning_tokens = (total_output_tokens as f64 * 0.21) as u64;
    let total_tokens = total_input_tokens + total_output_tokens;
    let total_cost_usd: f64 = ts.iter().map(|p| p.cost_usd).sum();
    let avg_latency_ms = if ts.is_empty() {
        0.0
    } else {
        ts.iter().map(|p| p.avg_latency_ms).sum::<f64>() / ts.len() as f64
    };

    let mut summary = UsageSummary {
        period_start: anchor - Duration::hours(24),
        period_end: anchor,
        total_requests,
        successful_requests,
        failed_requests,
        total_input_tokens,
        total_output_tokens,
        total_cache_read_tokens,
        total_cache_write_tokens,
        total_reasoning_tokens,
        total_tokens,
        total_cost_usd,
        avg_latency_ms,
        by_provider: Default::default(),
        by_model: Default::default(),
    };

    let provider_rows = [
        (
            "anthropic",
            1_248,
            8,
            4_380_000,
            1_120_000,
            2_190_000,
            412_000,
            310_000,
            18.42,
            412.0,
        ),
        (
            "openai", 914, 7, 3_120_000, 812_000, 1_310_000, 210_000, 198_000, 14.85, 368.0,
        ),
        (
            "gemini", 412, 4, 2_240_000, 428_000, 840_000, 148_000, 74_000, 4.32, 486.0,
        ),
        (
            "openrouter",
            246,
            12,
            742_000,
            198_000,
            260_000,
            52_000,
            36_000,
            3.18,
            692.0,
        ),
        (
            "deepseek", 426, 5, 986_000, 286_000, 420_000, 88_000, 42_000, 2.14, 524.0,
        ),
        (
            "groq", 318, 3, 524_000, 184_000, 120_000, 24_000, 14_000, 0.78, 118.0,
        ),
        (
            "ollama-local",
            104,
            1,
            141_000,
            103_000,
            0,
            0,
            12_000,
            0.0,
            246.0,
        ),
    ];

    for (pid, reqs, errs, inp, out, cr, cw, reas, cost, lat) in provider_rows {
        summary.by_provider.insert(
            pid.to_string(),
            ProviderUsageBreakdown {
                provider_id: pid.to_string(),
                requests: reqs,
                errors: errs,
                input_tokens: inp,
                output_tokens: out,
                cache_read_tokens: cr,
                cache_write_tokens: cw,
                reasoning_tokens: reas,
                total_tokens: inp + out,
                cost_usd: cost,
                avg_latency_ms: lat,
            },
        );
    }

    let model_rows = [
        ("claude-sonnet-4-6", 942, 3_180_000, 814_000, 11.40, 378.0),
        ("claude-opus-4-6", 306, 1_200_000, 306_000, 7.02, 1_140.0),
        ("gpt-5-codex", 648, 2_240_000, 588_000, 10.65, 342.0),
        ("o3", 266, 880_000, 224_000, 4.20, 1_290.0),
        ("gemini-2.5-pro", 264, 1_780_000, 312_000, 3.64, 540.0),
        ("deepseek-chat", 342, 790_000, 228_000, 1.52, 468.0),
        (
            "llama-3.3-70b-versatile",
            318,
            524_000,
            184_000,
            0.78,
            118.0,
        ),
        ("qwen2.5-coder:32b", 104, 141_000, 103_000, 0.0, 246.0),
    ];

    for (model, reqs, inp, out, cost, lat) in model_rows {
        summary.by_model.insert(
            model.to_string(),
            ModelUsageBreakdown {
                model: model.to_string(),
                requests: reqs,
                input_tokens: inp,
                output_tokens: out,
                total_tokens: inp + out,
                cost_usd: cost,
                avg_latency_ms: lat,
            },
        );
    }

    summary
}

struct DemoLogSeed {
    id: &'static str,
    secs_ago: i64,
    path: &'static str,
    ingress: WireFormat,
    egress: WireFormat,
    provider_id: &'static str,
    account_id: &'static str,
    requested_model: &'static str,
    resolved_model: &'static str,
    status_code: u16,
    latency_ms: u64,
    ttft_ms: Option<u64>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read: u64,
    reasoning: u64,
    cost_usd: f64,
    scenario: &'static str,
    rule_id: Option<&'static str>,
    combo_id: Option<&'static str>,
    combo_strategy: Option<ComboStrategy>,
    thinking_level: Option<ThinkingLevel>,
    error: Option<&'static str>,
    failover_from: Option<(&'static str, u16, u64, &'static str)>,
    req_preview: &'static str,
    resp_preview: &'static str,
}

fn demo_request_logs(
    anchor: DateTime<Utc>,
) -> (Vec<RequestLogEntry>, HashMap<String, RequestLogDetail>) {
    let seeds = [
        DemoLogSeed {
            id: "req_01962a84f01b4a01",
            secs_ago: 12,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "claude-opus-4-6(high)",
            resolved_model: "claude-opus-4-6",
            status_code: 200,
            latency_ms: 1_842,
            ttft_ms: Some(312),
            input_tokens: 18_420,
            output_tokens: 1_640,
            cache_read: 12_400,
            reasoning: 620,
            cost_usd: 0.1482,
            scenario: "think",
            rule_id: Some("rule-arch-thinking"),
            combo_id: None,
            combo_strategy: None,
            thinking_level: Some(ThinkingLevel::High),
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-opus-4-6(high)","stream":true,"thinking":{"type":"enabled","budget_tokens":16384},"messages":[{"role":"user","content":"Review the 3-layer circuit breaker state transitions for race conditions under concurrent 429 bursts."}]}"#,
            resp_preview: r#"{"id":"msg_01UR84f01b","role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"Verified: the RwLock write guard wraps both failure counter increments and cooldown_until assignment atomically. Recommend bounding HalfOpen probe concurrency to 1 in-flight probe."}]}"#,
        },
        DemoLogSeed {
            id: "req_01962a84d29c4a02",
            secs_ago: 34,
            path: "/v1/responses",
            ingress: WireFormat::OpenAiResponses,
            egress: WireFormat::OpenAiChat,
            provider_id: "openai",
            account_id: "acct-openai-main",
            requested_model: "coding-flagship",
            resolved_model: "gpt-5-codex",
            status_code: 200,
            latency_ms: 684,
            ttft_ms: Some(164),
            input_tokens: 9_840,
            output_tokens: 912,
            cache_read: 6_100,
            reasoning: 0,
            cost_usd: 0.0418,
            scenario: "combo",
            rule_id: None,
            combo_id: Some("combo-coding-flagship"),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"coding-flagship","stream":true,"input":"Implement streaming SSE delta translator for Anthropic content_block_delta to OpenAI tool_calls."}"#,
            resp_preview: r#"{"model":"gpt-5-codex","status":"completed","output_text":"Added stateful tool_call_index tracker inside StreamTranslator so incremental input_json_delta fragments map deterministically to OpenAI function arguments."}"#,
        },
        DemoLogSeed {
            id: "req_01962a84b10e4a03",
            secs_ago: 58,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::OpenAiChat,
            provider_id: "groq",
            account_id: "acct-groq-fast",
            requested_model: "claude-3-5-haiku-20241022",
            resolved_model: "llama-3.3-70b-versatile",
            status_code: 200,
            latency_ms: 94,
            ttft_ms: Some(38),
            input_tokens: 1_840,
            output_tokens: 215,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0014,
            scenario: "rule",
            rule_id: Some("rule-fast-background"),
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-3-5-haiku-20241022","messages":[{"role":"user","content":"Generate a concise 4-word git commit title for adding Kumo dark tokens."}]}"#,
            resp_preview: r#"{"role":"assistant","content":"Add Kumo dark tokens"}"#,
        },
        DemoLogSeed {
            id: "req_01962a8488a14a04",
            secs_ago: 92,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::Gemini,
            provider_id: "gemini",
            account_id: "acct-gemini-studio",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "gemini-2.5-pro",
            status_code: 200,
            latency_ms: 1_214,
            ttft_ms: Some(274),
            input_tokens: 94_600,
            output_tokens: 1_420,
            cache_read: 48_000,
            reasoning: 280,
            cost_usd: 0.1326,
            scenario: "longContext",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-sonnet-4-6","estimated_tokens":94600,"messages":[{"role":"user","content":"Cross-reference all 14 wire format translators across crates/ur-translators for schema drift."}]}"#,
            resp_preview: r#"{"model":"gemini-2.5-pro","content":"Audited 14 wire formats: OpenAI Chat, Responses, Anthropic Messages, Gemini, Vertex, and Ollama all preserve tool_call_id and cache_control markers cleanly."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8460f94a05",
            secs_ago: 138,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::OpenAiChat,
            provider_id: "openrouter",
            account_id: "acct-openrouter-pool",
            requested_model: "openrouter,anthropic/claude-sonnet-4-6",
            resolved_model: "anthropic/claude-sonnet-4-6",
            status_code: 429,
            latency_ms: 892,
            ttft_ms: None,
            input_tokens: 6_420,
            output_tokens: 0,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0,
            scenario: "explicit",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: Some(
                "HTTP 429 Too Many Requests: upstream provider rate limit exceeded (Retry-After: 20s)",
            ),
            failover_from: None,
            req_preview: r#"{"model":"openrouter,anthropic/claude-sonnet-4-6","messages":[{"role":"user","content":"Summarize benchmark diff across 22 combo strategies."}]}"#,
            resp_preview: r#"{"error":{"type":"rate_limit_error","message":"Provider returned 429; account transitioned to HalfOpen cooldown."}}"#,
        },
        DemoLogSeed {
            id: "req_01962a8443d24a06",
            secs_ago: 175,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "claude-sonnet-4-6",
            status_code: 200,
            latency_ms: 518,
            ttft_ms: Some(142),
            input_tokens: 14_200,
            output_tokens: 740,
            cache_read: 10_800,
            reasoning: 0,
            cost_usd: 0.0321,
            scenario: "default",
            rule_id: None,
            combo_id: Some("combo-coding-flagship"),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: None,
            error: None,
            failover_from: Some((
                "openrouter",
                429,
                214,
                "HTTP 429 rate limited — failed over to Anthropic Production",
            )),
            req_preview: r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"Write unit tests for SQLite FTS5 BM25 context archive search ranking."}]}"#,
            resp_preview: r#"{"role":"assistant","content":"Added 4 deterministic tests covering phrase matching, prefix queries, snippet highlighting, and BM25 score ordering."}"#,
        },
        DemoLogSeed {
            id: "req_01962a841e774a07",
            secs_ago: 230,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::OpenAiChat,
            provider_id: "deepseek",
            account_id: "acct-deepseek-api",
            requested_model: "cost-smart",
            resolved_model: "deepseek-chat",
            status_code: 200,
            latency_ms: 486,
            ttft_ms: Some(132),
            input_tokens: 7_920,
            output_tokens: 1_120,
            cache_read: 4_200,
            reasoning: 0,
            cost_usd: 0.0048,
            scenario: "combo",
            rule_id: None,
            combo_id: Some("combo-cost-smart"),
            combo_strategy: Some(ComboStrategy::CostOptimized),
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"cost-smart","messages":[{"role":"user","content":"Draft OpenAPI 3.1 schema snippets for /api/v1/combos and /api/v1/simulate."}]}"#,
            resp_preview: r#"{"model":"deepseek-chat","content":"Generated strict OpenAPI 3.1 component schemas for ComboConfig, RouteInput, and RouteDecision."}"#,
        },
        DemoLogSeed {
            id: "req_01962a83f9044a08",
            secs_ago: 310,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::Ollama,
            provider_id: "ollama-local",
            account_id: "acct-ollama-local",
            requested_model: "local/qwen2.5-coder:32b",
            resolved_model: "qwen2.5-coder:32b",
            status_code: 200,
            latency_ms: 238,
            ttft_ms: Some(62),
            input_tokens: 3_420,
            output_tokens: 460,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0,
            scenario: "rule",
            rule_id: Some("rule-local-private"),
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"local/qwen2.5-coder:32b","messages":[{"role":"user","content":"Sanitize sensitive environment variables in local config diff before export."}]}"#,
            resp_preview: r#"{"model":"qwen2.5-coder:32b","content":"Replaced plaintext credential keys with ${VAR_NAME} placeholders while preserving non-secret gateway ports and host bindings."}"#,
        },
        DemoLogSeed {
            id: "req_01962a83c4b24a09",
            secs_ago: 410,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "consensus-panel",
            resolved_model: "claude-opus-4-6",
            status_code: 200,
            latency_ms: 2_840,
            ttft_ms: Some(488),
            input_tokens: 24_600,
            output_tokens: 2_180,
            cache_read: 14_200,
            reasoning: 980,
            cost_usd: 0.2410,
            scenario: "combo",
            rule_id: None,
            combo_id: Some("combo-consensus-panel"),
            combo_strategy: Some(ComboStrategy::Fusion),
            thinking_level: Some(ThinkingLevel::High),
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"consensus-panel","messages":[{"role":"user","content":"Evaluate AES-256-GCM nonce generation and master key permissions in ur-storage."}]}"#,
            resp_preview: r#"{"model":"claude-opus-4-6","content":"Fusion Panel Consensus (3/3 agreement): 96-bit CSPRNG nonces per write with 0600 file mode on .master.key pass security audit."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8390e54a10",
            secs_ago: 520,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::Gemini,
            provider_id: "gemini",
            account_id: "acct-gemini-studio",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "gemini-2.5-flash",
            status_code: 200,
            latency_ms: 342,
            ttft_ms: Some(98),
            input_tokens: 4_120,
            output_tokens: 610,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0029,
            scenario: "webSearch",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-sonnet-4-6","tools":[{"type":"web_search_20250305","name":"web_search"}],"messages":[{"role":"user","content":"Check latest Axum 0.8 SSE KeepAlive API changes."}]}"#,
            resp_preview: r#"{"model":"gemini-2.5-flash","content":"Axum 0.8 keeps axum::response::sse::KeepAlive::new().interval(...) with path syntax changed to /{param}."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8368f14a11",
            secs_ago: 640,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "claude-sonnet-4-6",
            status_code: 200,
            latency_ms: 612,
            ttft_ms: Some(158),
            input_tokens: 11_480,
            output_tokens: 685,
            cache_read: 6_400,
            reasoning: 0,
            cost_usd: 0.0294,
            scenario: "image",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":[{"type":"image","media_type":"image/png"},{"type":"text","text":"Audit Kumo LayerCard corner concentricity in this desktop screenshot."}]}]}"#,
            resp_preview: r#"{"role":"assistant","content":"Outer tray radius 12px with 4px padding yields exact 8px inner radius; contrast ratios pass WCAG AA in both themes."}"#,
        },
        DemoLogSeed {
            id: "req_01962a833a444a12",
            secs_ago: 790,
            path: "/v1/responses",
            ingress: WireFormat::OpenAiResponses,
            egress: WireFormat::OpenAiResponses,
            provider_id: "openai",
            account_id: "acct-openai-main",
            requested_model: "openai/o3(high)",
            resolved_model: "o3",
            status_code: 200,
            latency_ms: 1_560,
            ttft_ms: Some(392),
            input_tokens: 8_940,
            output_tokens: 1_310,
            cache_read: 2_800,
            reasoning: 740,
            cost_usd: 0.0892,
            scenario: "explicit",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: Some(ThinkingLevel::High),
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"openai/o3(high)","input":"Prove termination of exponential backoff cooldown clamping at cooldown_max_secs."}"#,
            resp_preview: r#"{"model":"o3","output_text":"With saturating shift capped at 6 and min(cooldown_max_secs), delay is strictly bounded in [base, max] with zero integer overflow."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8301c94a13",
            secs_ago: 930,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "claude-sonnet-4-6",
            status_code: 529,
            latency_ms: 1_420,
            ttft_ms: None,
            input_tokens: 15_200,
            output_tokens: 0,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0,
            scenario: "default",
            rule_id: None,
            combo_id: Some("combo-coding-flagship"),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: None,
            error: Some(
                "HTTP 529 Overloaded: Anthropic API temporarily overloaded; failover triggered",
            ),
            failover_from: None,
            req_preview: r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"Refactor CLI statusline formatter for plain ASCII terminals."}]}"#,
            resp_preview: r#"{"error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        },
        DemoLogSeed {
            id: "req_01962a82d0b64a14",
            secs_ago: 932,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::OpenAiChat,
            provider_id: "openai",
            account_id: "acct-openai-main",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "gpt-5-codex",
            status_code: 200,
            latency_ms: 462,
            ttft_ms: Some(128),
            input_tokens: 15_200,
            output_tokens: 840,
            cache_read: 8_400,
            reasoning: 0,
            cost_usd: 0.0396,
            scenario: "combo",
            rule_id: None,
            combo_id: Some("combo-coding-flagship"),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: None,
            error: None,
            failover_from: Some((
                "anthropic",
                529,
                312,
                "HTTP 529 overloaded — seamlessly failed over to OpenAI Enterprise",
            )),
            req_preview: r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"Refactor CLI statusline formatter for plain ASCII terminals."}]}"#,
            resp_preview: r#"{"model":"gpt-5-codex","content":"Updated StatuslineOptions::plain() to strip ANSI escape sequences and emit compact metric tokens."}"#,
        },
        DemoLogSeed {
            id: "req_01962a82a4e84a15",
            secs_ago: 1_180,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::OpenAiChat,
            provider_id: "groq",
            account_id: "acct-groq-fast",
            requested_model: "groq/llama-3.3-70b-versatile",
            resolved_model: "llama-3.3-70b-versatile",
            status_code: 200,
            latency_ms: 112,
            ttft_ms: Some(41),
            input_tokens: 2_640,
            output_tokens: 390,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0021,
            scenario: "background",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"groq/llama-3.3-70b-versatile","messages":[{"role":"user","content":"Summarize 12 session transcripts into FTS5 context archive tags."}]}"#,
            resp_preview: r#"{"model":"llama-3.3-70b-versatile","content":"Tagged sessions: circuit-breaker, kumo-design, sse-streaming, oauth-pkce, ccr-migration."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8278c04a16",
            secs_ago: 1_410,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::OpenAiChat,
            provider_id: "deepseek",
            account_id: "acct-deepseek-api",
            requested_model: "deepseek/deepseek-reasoner",
            resolved_model: "deepseek-reasoner",
            status_code: 504,
            latency_ms: 3_120,
            ttft_ms: None,
            input_tokens: 11_100,
            output_tokens: 0,
            cache_read: 0,
            reasoning: 0,
            cost_usd: 0.0,
            scenario: "explicit",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: Some(ThinkingLevel::Medium),
            error: Some("HTTP 504 Gateway Timeout: upstream stream stalled before first token"),
            failover_from: None,
            req_preview: r#"{"model":"deepseek/deepseek-reasoner","messages":[{"role":"user","content":"Trace multi-hop proxy header stripping for x-api-key forwarding."}]}"#,
            resp_preview: r#"{"error":{"type":"timeout_error","message":"Upstream read timed out after 3120ms"}}"#,
        },
        DemoLogSeed {
            id: "req_01962a8249f34a17",
            secs_ago: 1_690,
            path: "/v1/messages",
            ingress: WireFormat::AnthropicMessages,
            egress: WireFormat::AnthropicMessages,
            provider_id: "anthropic",
            account_id: "acct-anthropic-main",
            requested_model: "claude-sonnet-4-6",
            resolved_model: "claude-sonnet-4-6",
            status_code: 200,
            latency_ms: 388,
            ttft_ms: Some(119),
            input_tokens: 12_900,
            output_tokens: 540,
            cache_read: 9_600,
            reasoning: 0,
            cost_usd: 0.0246,
            scenario: "default",
            rule_id: None,
            combo_id: Some("combo-coding-flagship"),
            combo_strategy: Some(ComboStrategy::Priority),
            thinking_level: None,
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"Add atomic .ur.bak rollback coverage for Codex TOML config patching."}]}"#,
            resp_preview: r#"{"role":"assistant","content":"Added restore_agent_backup_in_home test verifying original comments and [sandbox] keys are restored byte-for-byte."}"#,
        },
        DemoLogSeed {
            id: "req_01962a8218a04a18",
            secs_ago: 1_980,
            path: "/v1/chat/completions",
            ingress: WireFormat::OpenAiChat,
            egress: WireFormat::Ollama,
            provider_id: "ollama-local",
            account_id: "acct-ollama-local",
            requested_model: "ollama-local,deepseek-r1:32b",
            resolved_model: "deepseek-r1:32b",
            status_code: 200,
            latency_ms: 312,
            ttft_ms: Some(84),
            input_tokens: 4_850,
            output_tokens: 720,
            cache_read: 0,
            reasoning: 260,
            cost_usd: 0.0,
            scenario: "explicit",
            rule_id: None,
            combo_id: None,
            combo_strategy: None,
            thinking_level: Some(ThinkingLevel::Low),
            error: None,
            failover_from: None,
            req_preview: r#"{"model":"ollama-local,deepseek-r1:32b","messages":[{"role":"user","content":"Verify local Ollama NDJSON stream chunk parser handles empty keepalive lines."}]}"#,
            resp_preview: r#"{"model":"deepseek-r1:32b","content":"Confirmed: blank NDJSON lines are skipped before JSON deserialization and done:true emits final TokenUsage."}"#,
        },
    ];

    let mut logs = Vec::with_capacity(seeds.len());
    let mut details = HashMap::with_capacity(seeds.len());

    for seed in seeds {
        let ts = anchor - Duration::seconds(seed.secs_ago);
        let mut attempts = Vec::new();
        if let Some((fail_provider, fail_status, fail_lat, fail_msg)) = seed.failover_from {
            attempts.push(RouteAttempt {
                provider_id: fail_provider.to_string(),
                account_id: None,
                model: seed.requested_model.to_string(),
                status_code: Some(fail_status),
                latency_ms: fail_lat,
                succeeded: false,
                error: Some(fail_msg.to_string()),
            });
        }
        attempts.push(RouteAttempt {
            provider_id: seed.provider_id.to_string(),
            account_id: Some(seed.account_id.to_string()),
            model: seed.resolved_model.to_string(),
            status_code: Some(seed.status_code),
            latency_ms: seed.latency_ms,
            succeeded: seed.status_code >= 200 && seed.status_code < 400,
            error: seed.error.map(str::to_string),
        });

        let trace = RouteTrace {
            request_id: seed.id.to_string(),
            requested_model: seed.requested_model.to_string(),
            resolved_provider: seed.provider_id.to_string(),
            resolved_account_id: Some(seed.account_id.to_string()),
            resolved_model: seed.resolved_model.to_string(),
            matched_scenario: Some(seed.scenario.to_string()),
            matched_rule_id: seed.rule_id.map(str::to_string),
            matched_rule_name: seed.rule_id.map(|r| match r {
                "rule-fast-background" => "Fast Haiku Background Offload".to_string(),
                "rule-arch-thinking" => "Architecture Deep Thinking Escalation".to_string(),
                "rule-local-private" => "Local Air-Gapped Prefix".to_string(),
                other => other.to_string(),
            }),
            matched_combo_id: seed.combo_id.map(str::to_string),
            combo_strategy: seed.combo_strategy,
            thinking_level: seed.thinking_level,
            estimated_input_tokens: seed.input_tokens,
            attempts,
            token_saver_applied: seed.input_tokens > 8_000,
            tokens_saved: if seed.input_tokens > 8_000 {
                seed.input_tokens / 12
            } else {
                0
            },
            timestamp: ts,
        };

        let entry = RequestLogEntry {
            id: seed.id.to_string(),
            timestamp: ts,
            method: "POST".to_string(),
            path: seed.path.to_string(),
            ingress_format: seed.ingress,
            egress_format: seed.egress,
            provider_id: seed.provider_id.to_string(),
            account_id: Some(seed.account_id.to_string()),
            requested_model: seed.requested_model.to_string(),
            resolved_model: seed.resolved_model.to_string(),
            api_key_id: Some("key-claude-local".to_string()),
            status_code: seed.status_code,
            latency_ms: seed.latency_ms,
            ttft_ms: seed.ttft_ms,
            stream: true,
            usage: TokenUsage {
                input_tokens: seed.input_tokens,
                output_tokens: seed.output_tokens,
                cache_read_tokens: seed.cache_read,
                cache_write_tokens: 0,
                reasoning_tokens: seed.reasoning,
                total_tokens: seed.input_tokens + seed.output_tokens,
            },
            cost_usd: seed.cost_usd,
            scenario: Some(seed.scenario.to_string()),
            rule_id: seed.rule_id.map(str::to_string),
            combo_id: seed.combo_id.map(str::to_string),
            error: seed.error.map(str::to_string),
            trace: Some(trace),
        };

        details.insert(
            entry.id.clone(),
            RequestLogDetail {
                entry: entry.clone(),
                request_preview: Some(seed.req_preview.to_string()),
                response_preview: Some(seed.resp_preview.to_string()),
            },
        );
        logs.push(entry);
    }

    (logs, details)
}

fn demo_api_keys(anchor: DateTime<Utc>) -> (Vec<ApiKeyPolicy>, Vec<UiKeySummary>) {
    let defs = [
        (
            "key-claude-local",
            "Claude Code Local",
            "ur_live_8a9f",
            true,
            1_842u64,
            24.68f64,
            Some(120u32),
            Some(40.0f64),
            14i64,
        ),
        (
            "key-ide-suite",
            "Cursor & Windsurf IDE",
            "ur_live_3c21",
            true,
            1_126,
            13.94,
            Some(90),
            Some(25.0),
            9,
        ),
        (
            "key-ci-reviewer",
            "CI PR Reviewer",
            "ur_live_7e04",
            true,
            584,
            4.82,
            Some(60),
            Some(15.0),
            5,
        ),
        (
            "key-staging-sandbox",
            "Staging Sandbox",
            "ur_test_1b55",
            false,
            116,
            0.25,
            Some(30),
            Some(5.0),
            2,
        ),
    ];

    let mut policies = Vec::with_capacity(defs.len());
    let mut summaries = Vec::with_capacity(defs.len());

    for (
        id,
        name,
        prefix,
        enabled,
        total_requests,
        total_cost_usd,
        rpm_limit,
        daily_budget_usd,
        days_ago,
    ) in defs
    {
        policies.push(ApiKeyPolicy {
            id: id.to_string(),
            name: name.to_string(),
            key_prefix: prefix.to_string(),
            key_hash: ApiKeyPolicy::hash_key(&format!("{prefix}_deterministic_demo_seed")),
            enabled,
            allowed_models: Vec::new(),
            allowed_providers: Vec::new(),
            rpm_limit,
            daily_budget_usd,
            created_at: anchor - Duration::days(days_ago),
        });
        summaries.push(UiKeySummary {
            id: id.to_string(),
            name: name.to_string(),
            key_prefix: prefix.to_string(),
            enabled,
            total_requests,
            total_cost_usd,
            rpm_limit,
            daily_budget_usd,
        });
    }

    (policies, summaries)
}

fn demo_agent_rows(base_url: &str) -> Vec<AgentRowView> {
    let installed_map: HashMap<&'static str, (&'static str, bool)> = HashMap::from([
        ("claude-code", ("/opt/homebrew/bin/claude", true)),
        ("codex", ("/opt/homebrew/bin/codex", true)),
        ("opencode", ("/opt/homebrew/bin/opencode", true)),
        ("cursor", ("/Applications/Cursor.app", true)),
        ("gemini-cli", ("/opt/homebrew/bin/gemini", true)),
        ("aider", ("/Users/dev/.local/bin/aider", false)),
        (
            "cline",
            ("~/.vscode/extensions/saoudrizwan.claude-dev", false),
        ),
        ("zed", ("/Applications/Zed.app", false)),
    ]);

    all_agents()
        .iter()
        .map(|spec| {
            let mut row = AgentRowView::from_spec(spec, base_url, "ur_live_8a9f••••");
            if let Some(&(path, configured)) = installed_map.get(spec.id) {
                row.installed = true;
                row.binary_path = Some(path.to_string());
                row.configured_for_ur = configured;
            }
            row
        })
        .collect()
}

fn demo_archive_hits(anchor: DateTime<Utc>) -> Vec<ContextArchiveHit> {
    vec![
        ContextArchiveHit {
            id: 101,
            session_id: "sess_cc_94a2".to_string(),
            provider_id: "anthropic".to_string(),
            model: "claude-opus-4-6".to_string(),
            role: "assistant".to_string(),
            content: "3-layer circuit breaker isolates provider-level outages, per-account rate-limit lockouts, and model-level 429 cooldowns independently with atomic transitions.".to_string(),
            summary: "Circuit breaker 3-layer isolation invariants".to_string(),
            created_at: anchor - Duration::minutes(42),
            score: 8.94,
            snippet: Some("3-layer <b>circuit breaker</b> isolates provider-level outages and per-account cooldowns...".to_string()),
        },
        ContextArchiveHit {
            id: 98,
            session_id: "sess_codex_18f1".to_string(),
            provider_id: "openai".to_string(),
            model: "gpt-5-codex".to_string(),
            role: "assistant".to_string(),
            content: "When OpenRouter returns HTTP 429, ComboStrategy::Priority automatically fails over to Anthropic Production while opening a 20s HalfOpen probe window.".to_string(),
            summary: "Priority failover during OpenRouter 429 burst".to_string(),
            created_at: anchor - Duration::hours(3),
            score: 7.42,
            snippet: Some("automatically fails over while opening a 20s <b>HalfOpen</b> probe window...".to_string()),
        },
        ContextArchiveHit {
            id: 91,
            session_id: "sess_fusion_04c7".to_string(),
            provider_id: "gemini".to_string(),
            model: "gemini-2.5-pro".to_string(),
            role: "assistant".to_string(),
            content: "Fusion consensus panel compares Claude Opus, o3, and Gemini 2.5 Pro responses in parallel before synthesizing a single verified output via the judge model.".to_string(),
            summary: "Multi-model Fusion consensus synthesis pattern".to_string(),
            created_at: anchor - Duration::hours(7),
            score: 6.18,
            snippet: Some("<b>Fusion</b> consensus panel compares Claude Opus, o3, and Gemini 2.5 Pro...".to_string()),
        },
    ]
}

// ── Unit & Integration Tests ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_page_covers_all_10_views_4_sections_and_shortcuts() {
        assert_eq!(NavPage::ALL.len(), 11);
        assert_eq!(NavPage::SECTIONS.len(), 4);

        let mut seen_ids = HashSet::new();
        let mut seen_shortcuts = HashSet::new();
        for &page in NavPage::ALL {
            assert!(
                seen_ids.insert(page.id()),
                "duplicate page id {}",
                page.id()
            );
            assert!(
                seen_shortcuts.insert(page.shortcut_index()),
                "duplicate shortcut index {}",
                page.shortcut_index()
            );
            assert!(!page.title().is_empty());
            assert!(!page.subtitle().is_empty());
            assert_eq!(NavPage::from_id(page.id()), Some(page));
            assert_eq!(
                NavPage::from_shortcut_index(page.shortcut_index()),
                Some(page)
            );
            assert!(NavPage::in_section(page.section()).contains(&page));
        }

        assert_eq!(NavPage::in_section("Gateway").len(), 4);
        assert_eq!(NavPage::in_section("Ecosystem").len(), 2);
        assert_eq!(NavPage::in_section("Observability").len(), 3);
        assert_eq!(NavPage::in_section("Control").len(), 2);
        assert_eq!(NavPage::from_shortcut_key('1'), Some(NavPage::Overview));
        assert_eq!(NavPage::from_shortcut_key('0'), Some(NavPage::Settings));
        assert_eq!(NavPage::from_shortcut_index(10), Some(NavPage::Settings));
        assert_eq!(NavPage::from_id("keys"), Some(NavPage::KeysMcp));
    }

    #[test]
    fn app_state_new_loads_real_575_providers_and_42_agents() {
        let state = AppState::new();
        assert_eq!(ProviderRegistry::global().len(), 575);
        assert_eq!(state.filtered_providers().len(), 575);
        assert_eq!(state.agents.len(), 42);
        assert!(!state.gateway_running);
        assert_eq!(state.gateway_base_url(), "http://127.0.0.1:3456");
        assert_eq!(state.live_rps.get().as_ref(), "0.0 req/s");
        assert_eq!(state.live_tps.get().as_ref(), "0 tok/s");
    }

    #[test]
    fn demo_seeded_is_deterministic_and_populated_for_all_10_views() {
        let a = AppState::demo_seeded();
        let b = AppState::demo_seeded();

        assert!(a.gateway_running);
        assert_eq!(a.config.providers.len(), 7);
        assert_eq!(a.config.combos.len(), 3);
        assert_eq!(a.config.rules.len(), 3);
        assert_eq!(a.health.len(), 7);
        assert_eq!(a.logs.len(), 18);
        assert_eq!(a.timeseries.len(), 24);
        assert_eq!(a.api_keys.len(), 4);
        assert_eq!(a.agents.len(), 42);
        assert_eq!(a.archive_hits.len(), 3);

        // Verify every configured provider ID resolves in the real 574-provider catalog.
        for acct in &a.config.providers {
            assert!(
                ProviderRegistry::global().get(&acct.provider_id).is_some(),
                "demo account provider '{}' not found in ProviderRegistry::global()",
                acct.provider_id
            );
        }

        // Verify exactly 1 degraded (HalfOpen) circuit snapshot for realistic status badges.
        let degraded = a
            .health
            .iter()
            .filter(|h| h.circuit_state != CircuitState::Closed)
            .count();
        assert_eq!(degraded, 1);
        assert_eq!(a.status.healthy_providers, 6);
        assert_eq!(a.status.active_providers, 7);

        // Deterministic equality across independent seeds.
        assert_eq!(a.config, b.config);
        assert_eq!(a.health, b.health);
        assert_eq!(a.logs, b.logs);
        assert_eq!(a.timeseries, b.timeseries);
        assert_eq!(a.usage, b.usage);
        assert_eq!(a.api_keys, b.api_keys);
        assert_eq!(a.route_sim.last_decision, b.route_sim.last_decision);
        assert!(a.selected_log_detail.is_some());

        // Cross-view telemetry reconciliation (timeseries == usage == by_provider == health == keys).
        let prov_reqs: u64 = a.usage.by_provider.values().map(|p| p.requests).sum();
        let prov_cost: f64 = a.usage.by_provider.values().map(|p| p.cost_usd).sum();
        let health_cost: f64 = a.health.iter().map(|h| h.daily_spend_usd).sum();
        let key_reqs: u64 = a.api_keys.iter().map(|k| k.total_requests).sum();
        let key_cost: f64 = a.api_keys.iter().map(|k| k.total_cost_usd).sum();
        assert_eq!(a.usage.total_requests, prov_reqs);
        assert_eq!(a.usage.total_requests, key_reqs);
        assert_eq!(a.status.total_requests, a.usage.total_requests);
        assert!((a.usage.total_cost_usd - prov_cost).abs() < 1e-6);
        assert!((a.usage.total_cost_usd - health_cost).abs() < 1e-6);
        assert!((a.usage.total_cost_usd - key_cost).abs() < 1e-6);
    }

    #[test]
    fn filtered_providers_supports_categories_search_and_configured_first() {
        let mut state = AppState::demo_seeded();

        // All with empty search keeps all 574 and floats configured accounts first.
        let all = state.filtered_providers();
        assert_eq!(all.len(), 575);
        for spec in all.iter().take(7) {
            assert!(
                state.is_provider_configured(&spec.id),
                "expected '{}' at top of All list to be configured",
                spec.id
            );
        }

        // Configured filter returns exactly the 7 configured providers.
        state.provider_category = ProviderFilterCategory::Configured;
        assert_eq!(state.filtered_providers().len(), 7);
        assert_eq!(state.category_count(ProviderFilterCategory::Configured), 7);

        // OAuth, Free, Local, Search, Media, CloudAgent categories are non-empty.
        for cat in [
            ProviderFilterCategory::OAuth,
            ProviderFilterCategory::Free,
            ProviderFilterCategory::ApiKey,
            ProviderFilterCategory::WebCookie,
            ProviderFilterCategory::Local,
            ProviderFilterCategory::Search,
            ProviderFilterCategory::Media,
            ProviderFilterCategory::CloudAgent,
        ] {
            state.provider_category = cat;
            assert!(
                !state.filtered_providers().is_empty(),
                "category {:?} should match providers in catalog",
                cat
            );
        }

        // Search ranks exact match first.
        state.provider_category = ProviderFilterCategory::All;
        state.provider_search.replace_text("deepseek");
        let hits = state.filtered_providers();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, "deepseek");
    }

    #[test]
    fn hydrate_agent_selection_restores_saved_target_from_fresh_snapshot() {
        let mut state = AppState::new();
        let spec = ur_agents::find_agent("pi").expect("pi spec");
        let mut row = AgentRowView::from_spec(spec, &state.gateway_base_url(), "ur-local-key");
        row.installed = true;
        row.configured_for_ur = true;
        state.agents = vec![row];
        state
            .saved_agent_targets
            .insert("pi".into(), "workbuddy/kimi-k3.2-flash".into());

        state.hydrate_agent_selection(Some("workbuddy/kimi-k3.2-flash"));

        assert_eq!(state.selected_agent_id.as_deref(), Some("pi"));
        assert_eq!(
            state.agent_model_selection.provider_id.as_deref(),
            Some("workbuddy")
        );
        assert_eq!(
            state.agent_model_selection.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );
        assert_eq!(
            state.last_saved_agent_model.provider_id.as_deref(),
            Some("workbuddy")
        );
        assert_eq!(
            state.last_saved_agent_model.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );
    }

    #[test]
    fn hydrate_agent_selection_uses_per_agent_target_when_last_target_is_missing() {
        let mut state = AppState::new();
        let spec = ur_agents::find_agent("opencode").expect("opencode spec");
        let mut row = AgentRowView::from_spec(spec, &state.gateway_base_url(), "ur-local-key");
        row.installed = true;
        row.configured_for_ur = true;
        state.agents = vec![row];
        state
            .saved_agent_targets
            .insert("opencode".into(), "workbuddy/kimi-k3.2-flash".into());

        state.hydrate_agent_selection(None);

        assert_eq!(state.selected_agent_id.as_deref(), Some("opencode"));
        assert_eq!(
            state.agent_model_selection.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );
        assert_eq!(
            state.last_saved_agent_model.provider_id.as_deref(),
            Some("workbuddy")
        );
    }

    #[test]
    fn agent_model_selection_rejects_incomplete_targets() {
        assert!(AgentModelSelection::from_target("workbuddy/kimi-k3.2-flash").is_some());
        assert!(AgentModelSelection::from_target(" /model").is_none());
        assert!(AgentModelSelection::from_target("provider/ ").is_none());
        assert!(AgentModelSelection::from_target("no-slash").is_none());
    }

    #[test]
    fn run_local_simulation_executes_real_routing_engine_across_scenarios_rules_and_combos() {
        let mut state = AppState::demo_seeded();

        // 1. Rule match (prompt contains "architecture")
        let initial = state
            .route_sim
            .last_decision
            .clone()
            .expect("demo_seeded pre-runs simulation");
        assert_eq!(initial.provider_id, "anthropic");
        assert_eq!(initial.model, "claude-opus-4-6");
        assert_eq!(
            initial.matched_rule.as_deref(),
            Some("Architecture Deep Thinking Escalation")
        );
        assert!(initial.thinking_summary.is_some());
        assert!(!initial.steps.is_empty());

        // 2. Named Fusion combo simulation
        state.route_sim.model_edit.replace_text("consensus-panel");
        state
            .route_sim
            .prompt_edit
            .replace_text("Compare two cache eviction designs.");
        state.route_sim.has_thinking = false;
        state.run_local_simulation();
        let fusion = state.route_sim.last_decision.as_ref().unwrap();
        assert_eq!(fusion.combo_name.as_deref(), Some("consensus-panel"));
        assert!(
            fusion
                .steps
                .iter()
                .any(|s| s.contains("Fusion parallel panel"))
        );
        assert!(fusion.steps.iter().any(|s| s.contains("Fusion judge")));

        // 3. Long-context scenario routing (> 60k tokens -> gemini-2.5-pro)
        state.route_sim.model_edit.replace_text("claude-sonnet-4-6");
        state
            .route_sim
            .prompt_edit
            .replace_text("Audit entire monorepo.");
        state.route_sim.tokens_edit.replace_text("85000");
        state.route_sim.is_web_search = false;
        state.route_sim.has_images = false;
        state.run_local_simulation();
        let long_ctx = state.route_sim.last_decision.as_ref().unwrap();
        assert_eq!(long_ctx.scenario, "longContext");
        assert_eq!(long_ctx.provider_id, "gemini");
        assert_eq!(long_ctx.model, "gemini-2.5-pro");

        // 4. Local prefix rule routing (`local/...` -> ollama-local)
        state.route_sim.model_edit.replace_text("local/coder");
        state.route_sim.tokens_edit.replace_text("1500");
        state.run_local_simulation();
        let local = state.route_sim.last_decision.as_ref().unwrap();
        assert_eq!(local.provider_id, "ollama-local");
        assert_eq!(local.model, "qwen2.5-coder:32b");
    }

    #[test]
    fn scenario_edit_sync_and_roundtrip_preserve_fields() {
        let mut state = AppState::demo_seeded();
        state.scenario_default_edit.replace_text("openai,gpt-5");
        state.scenario_threshold_edit.replace_text("90000");
        state
            .scenario_web_search_edit
            .replace_text("perplexity,sonar-pro");

        let built = state.scenarios_from_edits();
        assert_eq!(built.default.as_deref(), Some("openai,gpt-5"));
        assert_eq!(built.long_context_threshold, 90_000);
        assert_eq!(built.web_search.as_deref(), Some("perplexity,sonar-pro"));
        assert!(built.subagent_tag_enabled);

        state.config.scenarios = built;
        state.sync_scenario_edits();
        assert_eq!(state.scenario_default_edit.text, "openai,gpt-5");
        assert_eq!(state.scenario_threshold_edit.text, "90000");
    }

    #[test]
    fn modal_builders_and_command_channel_work_end_to_end() {
        let mut state = AppState::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        state.cmd_tx = Some(tx);

        // Provider modal
        let spec = ProviderRegistry::global().get("anthropic").unwrap();
        state.add_provider_modal.open_for_spec(spec);
        state
            .add_provider_modal
            .api_key_edit
            .replace_text("sk-ant-test-123");
        let acct = state.add_provider_modal.to_account_config(None).unwrap();
        assert_eq!(acct.provider_id, "anthropic");
        assert_eq!(acct.api_key.as_deref(), Some("sk-ant-test-123"));
        assert!(acct.models.is_empty());
        state.send_cmd(BackendCommand::UpsertAccount(acct));

        // Combo modal
        state.combo_modal.open_new();
        state.combo_modal.name_edit.replace_text("my-fast-pool");
        state.combo_modal.set_strategy(ComboStrategy::Latency);
        let combo = state.combo_modal.to_combo_config(None).unwrap();
        assert_eq!(combo.name, "my-fast-pool");
        assert_eq!(combo.strategy, ComboStrategy::Latency);
        assert_eq!(combo.targets.len(), 3);
        state.send_cmd(BackendCommand::UpsertCombo(combo));

        // API key modal
        state.create_key_modal.open_new();
        state.create_key_modal.name_edit.replace_text("CI Runner");
        let key_cmd = state.create_key_modal.parse_command().unwrap();
        state.send_cmd(key_cmd);

        assert!(matches!(
            rx.try_recv().unwrap(),
            BackendCommand::UpsertAccount(_)
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            BackendCommand::UpsertCombo(_)
        ));
        assert!(matches!(
            rx.try_recv().unwrap(),
            BackendCommand::CreateApiKey {
                name,
                rpm_limit: Some(120),
                daily_budget_usd: Some(25.0),
            } if name == "CI Runner"
        ));
    }

    #[test]
    fn toasts_logs_agents_and_command_palette_helpers_behave_cleanly() {
        let mut state = AppState::demo_seeded();
        state.now_secs = 10.0;
        state.push_toast("Saved", Some("Config updated".into()), StatusTone::Success);
        state.push_toast("Warning", None, StatusTone::Warning);
        assert_eq!(state.toasts.len(), 2);

        state.now_secs = 14.5;
        state.prune_expired_toasts();
        assert_eq!(state.toasts.len(), 1);
        assert_eq!(state.toasts[0].title, "Warning");

        // Log filtering & inspector hydration
        state.log_status_filter = LogStatusFilter::Error;
        let errs = state.filtered_logs();
        assert_eq!(errs.len(), 3);
        let first_err_id = errs[0].id.clone();
        state.select_log(&first_err_id);
        assert_eq!(
            state.selected_log_id.as_deref(),
            Some(first_err_id.as_str())
        );
        assert!(
            state
                .selected_log_detail
                .as_ref()
                .and_then(|d| d.request_preview.as_deref())
                .is_some()
        );

        // Agent filtering
        state.agent_filter.replace_text("claude");
        let matching_agents = state.filtered_agents();
        assert!(matching_agents.iter().any(|a| a.spec.id == "claude-code"));

        // Command palette search
        state.palette_query.replace_text("fusion");
        let palette = state.command_palette_items();
        assert!(
            palette
                .iter()
                .any(|item| item.kind == PaletteActionKind::Navigate(NavPage::Fusion))
        );
    }
    #[test]
    fn release_reconnect_invalidates_quota_and_identity() {
        let mut s = AppState::new();
        let mut config = UltimateConfig::default();
        config.providers.push(ProviderAccountConfig {
            id: "test".into(),
            provider_id: "mel".into(),
            oauth_access_token: Some("old".into()),
            ..Default::default()
        });
        s.apply_gateway_config(config.clone(), String::new());
        s.account_quotas.insert("test".into(), "50%".into());
        s.account_identities
            .insert("test".into(), "Personal".into());
        config.providers[0].oauth_access_token = Some("new".into());
        s.apply_gateway_config(config, String::new());
        assert!(s.account_quotas.is_empty() && s.account_identities.is_empty());
    }
}
