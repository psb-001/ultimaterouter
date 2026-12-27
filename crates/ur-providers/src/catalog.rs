//! Built-in catalog of 574 AI providers and 5,540+ models, plus a thread-safe
//! dynamic registry supporting custom OpenAI/Anthropic/generic compatible nodes.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::{IndexMap, IndexSet};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use ur_core::{AuthKind, Capability, ProviderAccountConfig, ProviderCategory, WireFormat};

/// Embedded raw JSON catalog of all built-in providers.
const PROVIDERS_CATALOG_JSON: &str = include_str!("../data/providers_catalog.json");

/// Global static immutable provider registry singleton.
static GLOBAL_REGISTRY: OnceLock<ProviderRegistry> = OnceLock::new();

/// OAuth 2.0 / Device Code metadata attached to an OAuth-capable provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_path: Option<String>,
}

/// Complete specification of a provider entry matching all 18 fields in `providers_catalog.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub category: ProviderCategory,
    pub auth_kind: AuthKind,
    pub wire_format: WireFormat,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_url: Option<String>,
    #[serde(default)]
    pub default_models: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub extra_headers: IndexMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthMetadata>,
    #[serde(default)]
    pub icon_slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub free_tier: bool,
    #[serde(default)]
    pub description: String,
}

impl ProviderSpec {
    /// Returns `true` if this provider advertises the given capability.
    pub fn has_capability(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }

    /// Returns `true` if this provider has an OAuth authorization URL suitable for PKCE flow.
    pub fn supports_oauth_pkce(&self) -> bool {
        self.oauth
            .as_ref()
            .is_some_and(|o| o.auth_url.as_deref().is_some_and(|u| !u.trim().is_empty()))
    }

    /// Returns `true` if this provider has an OAuth device authorization URL (RFC 8628).
    pub fn supports_device_code(&self) -> bool {
        self.oauth.as_ref().is_some_and(|o| {
            o.device_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty())
        })
    }

    /// Returns `true` if `key` matches this provider's canonical ID or any alias (case-insensitive).
    pub fn matches_id_or_alias(&self, key: &str) -> bool {
        let needle = key.trim();
        if needle.is_empty() {
            return false;
        }
        self.id.eq_ignore_ascii_case(needle)
            || self
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(needle))
    }
}

/// Model choices for a provider with at least one enabled account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfiguredModelProvider {
    pub id: String,
    pub name: String,
    pub models: Vec<String>,
    pub accepts_custom_model: bool,
}

impl ConfiguredModelProvider {
    pub fn target(&self, model: &str) -> Option<String> {
        let model = model.trim();
        (!model.is_empty()
            && model != "*"
            && !model.chars().any(char::is_whitespace)
            && (self.accepts_custom_model || self.models.iter().any(|id| id == model)))
        .then(|| format!("{}/{model}", self.id))
    }
}

pub fn mel_models() -> &'static IndexMap<String, (String, String, u64)> {
    static MODELS: std::sync::LazyLock<IndexMap<String, (String, String, u64)>> =
        std::sync::LazyLock::new(|| {
            serde_json::from_str(include_str!("../data/mel-models.json"))
                .expect("valid Mel catalog")
        });
    &MODELS
}

pub fn configured_model_providers(
    accounts: &[ProviderAccountConfig],
    mut live_models: impl FnMut(&ProviderAccountConfig) -> Option<Vec<String>>,
) -> Vec<ConfiguredModelProvider> {
    let registry = ProviderRegistry::global();
    let mut choices = IndexMap::<String, (ConfiguredModelProvider, IndexSet<String>)>::new();
    for account in accounts.iter().filter(|account| account.enabled) {
        let spec = registry.get(&account.provider_id);
        if spec.is_some_and(|spec| {
            matches!(
                spec.category,
                ProviderCategory::Search
                    | ProviderCategory::Audio
                    | ProviderCategory::Image
                    | ProviderCategory::Video
                    | ProviderCategory::Embedding
                    | ProviderCategory::System
            ) && !spec.capabilities.contains(&Capability::Chat)
        }) {
            continue;
        }
        let id = spec.map_or(account.provider_id.as_str(), |spec| spec.id.as_str());
        let (choice, unique) = choices.entry(id.to_string()).or_insert_with(|| {
            (
                ConfiguredModelProvider {
                    id: id.to_string(),
                    name: spec.map_or_else(|| account.label.clone(), |spec| spec.name.clone()),
                    models: Vec::new(),
                    accepts_custom_model: false,
                },
                IndexSet::new(),
            )
        });
        let unrestricted =
            account.models.is_empty() || account.models.iter().any(|id| id.trim() == "*");
        choice.accepts_custom_model |= unrestricted;
        let live = unrestricted.then(|| live_models(account)).flatten();
        let suggestions = if unrestricted {
            live.as_deref()
                .or_else(|| spec.map(|s| s.default_models.as_slice()))
                .unwrap_or_default()
        } else {
            &[]
        };
        let models = account.models.iter().chain(suggestions);
        for id in models
            .map(|id| id.trim())
            .filter(|id| !id.is_empty() && *id != "*")
        {
            if !unique.contains(id) {
                unique.insert(id.to_string());
            }
        }
    }
    let mut choices: Vec<_> = choices
        .into_values()
        .map(|(mut choice, unique)| {
            choice.models = unique.into_iter().collect();
            choice
        })
        .collect();
    choices.sort_by_cached_key(|provider| provider.name.to_lowercase());
    choices
}

/// Flattened catalog model listing entry spanning a provider and one of its default models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModelEntry {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub wire_format: WireFormat,
    pub free_tier: bool,
}

/// Immutable O(1)-indexed registry of built-in providers loaded from `providers_catalog.json`.
#[derive(Debug)]
pub struct ProviderRegistry {
    providers: Vec<ProviderSpec>,
    by_id: HashMap<String, usize>,
    by_alias: HashMap<String, usize>,
    by_model: HashMap<String, Vec<usize>>,
    by_model_leaf: HashMap<String, Vec<usize>>,
}

impl ProviderRegistry {
    /// Returns a reference to the lazily-initialized global static catalog of all built-in providers.
    pub fn global() -> &'static ProviderRegistry {
        GLOBAL_REGISTRY.get_or_init(|| {
            let mut specs: Vec<ProviderSpec> = serde_json::from_str(PROVIDERS_CATALOG_JSON)
                .expect("embedded providers_catalog.json must deserialize cleanly");
            // GitLab PKCE requires a public application registered by the operator.
            if let Some(oauth) = specs
                .iter_mut()
                .find(|s| s.id == "gitlab-duo")
                .and_then(|s| s.oauth.as_mut())
                && let Ok(id) = std::env::var("UR_GITLAB_OAUTH_CLIENT_ID")
                && !id.trim().is_empty()
            {
                oauth.client_id = Some(id.trim().to_owned());
            }
            if let Some(mel) = specs.iter_mut().find(|s| s.id == "mel") {
                mel.default_models.extend(
                    [
                        "auto-balanced",
                        "auto-cost-efficient",
                        "auto-genius",
                        "auto-open-weights",
                    ]
                    .map(String::from),
                );
                mel.default_models.extend(mel_models().keys().cloned());
            }
            Self::from_specs(specs)
        })
    }

    /// Build a `ProviderRegistry` from an explicit list of `ProviderSpec` records.
    pub fn from_specs(providers: Vec<ProviderSpec>) -> Self {
        let mut by_id = HashMap::with_capacity(providers.len());
        let mut by_alias = HashMap::new();
        let mut by_model: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_model_leaf: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, spec) in providers.iter().enumerate() {
            let id_key = normalize_key(&spec.id);
            by_id.insert(id_key, idx);

            for alias in &spec.aliases {
                let alias_key = normalize_key(alias);
                if !alias_key.is_empty() {
                    by_alias.entry(alias_key).or_insert(idx);
                }
            }

            let mut seen_exact = HashSet::new();
            let mut seen_leaf = HashSet::new();
            for model in &spec.default_models {
                // Never claim another vendor's unqualified model for a paid Mel route.
                if spec.id == "mel" && model != "auto" {
                    continue;
                }
                let m_lower = normalize_key(model);
                if m_lower.is_empty() {
                    continue;
                }
                if seen_exact.insert(m_lower.clone()) {
                    by_model.entry(m_lower.clone()).or_default().push(idx);
                }
                let leaf = model_leaf_key(&m_lower);
                if !leaf.is_empty() && seen_leaf.insert(leaf.to_string()) {
                    by_model_leaf.entry(leaf.to_string()).or_default().push(idx);
                }
            }
        }

        Self {
            providers,
            by_id,
            by_alias,
            by_model,
            by_model_leaf,
        }
    }

    /// Total number of providers in this registry.
    pub fn len(&self) -> usize {
        self.providers.len()
    }

    /// Returns `true` if this registry contains no providers.
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// O(1) lookup by canonical provider ID or any registered alias (case-insensitive).
    pub fn get(&self, id_or_alias: &str) -> Option<&ProviderSpec> {
        let key = normalize_key(id_or_alias);
        if key.is_empty() {
            return None;
        }
        let idx = self
            .by_id
            .get(&key)
            .or_else(|| self.by_alias.get(&key))
            .copied()?;
        self.providers.get(idx)
    }

    /// Resolve a provider ID or alias to its canonical provider ID.
    pub fn resolve_canonical_id(&self, id_or_alias: &str) -> Option<&str> {
        self.get(id_or_alias).map(|spec| spec.id.as_str())
    }

    /// Returns a slice of all providers in catalog order.
    pub fn all(&self) -> &[ProviderSpec] {
        &self.providers
    }

    /// Search providers with optional category/auth/free-tier filters and smart relevance ranking.
    ///
    /// Ranking hierarchy:
    /// 1. Exact canonical ID match
    /// 2. Exact alias / name match
    /// 3. Prefix match on ID, alias, or name
    /// 4. Substring match on ID, alias, or name
    /// 5. Exact or substring model ID match
    /// 6. Description / multi-token match
    pub fn search(
        &self,
        query: &str,
        category: Option<ProviderCategory>,
        auth_kind: Option<AuthKind>,
        free_only: bool,
    ) -> Vec<&ProviderSpec> {
        let q = query.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = q.split_whitespace().collect();

        let mut scored: Vec<(u32, &ProviderSpec)> = self
            .providers
            .iter()
            .filter(|spec| matches_filters(spec, category, auth_kind, free_only))
            .filter_map(|spec| {
                if q.is_empty() {
                    Some((0, spec))
                } else {
                    let score = relevance_score(spec, &q, &tokens);
                    (score > 0).then_some((score, spec))
                }
            })
            .collect();

        if !q.is_empty() {
            scored.sort_by(|(score_a, a), (score_b, b)| {
                score_b
                    .cmp(score_a)
                    .then_with(|| a.id.len().cmp(&b.id.len()))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }

        scored.into_iter().map(|(_, spec)| spec).collect()
    }

    /// Return all providers belonging to a specific `ProviderCategory`.
    pub fn by_category(&self, cat: ProviderCategory) -> Vec<&ProviderSpec> {
        self.providers
            .iter()
            .filter(|spec| spec.category == cat)
            .collect()
    }

    /// Count providers grouped by `ProviderCategory` in deterministic category order.
    pub fn category_counts(&self) -> IndexMap<ProviderCategory, usize> {
        count_by_category(self.providers.iter())
    }

    /// Find all providers advertising `model_id` in their `default_models`.
    ///
    /// Exact model ID matches are returned first, followed by normalized leaf matches
    /// (stripping provider prefixes like `openai/` or variant suffixes like `:free`).
    pub fn find_providers_for_model(&self, model_id: &str) -> Vec<&ProviderSpec> {
        let needle = normalize_key(model_id);
        if needle.is_empty() {
            return Vec::new();
        }

        let mut seen = HashSet::new();
        let mut results = Vec::new();

        if let Some(indices) = self.by_model.get(&needle) {
            for &idx in indices {
                if seen.insert(idx) {
                    results.push(&self.providers[idx]);
                }
            }
        }

        let leaf = model_leaf_key(&needle);
        if !leaf.is_empty()
            && let Some(indices) = self.by_model_leaf.get(leaf)
        {
            for &idx in indices {
                if seen.insert(idx) {
                    results.push(&self.providers[idx]);
                }
            }
        }

        results
    }

    /// Return a flattened listing of every `(provider, model)` entry in the registry.
    pub fn all_models(&self) -> Vec<CatalogModelEntry> {
        collect_models(self.providers.iter())
    }

    /// Return all providers that carry OAuth metadata.
    pub fn oauth_providers(&self) -> Vec<&ProviderSpec> {
        self.providers
            .iter()
            .filter(|spec| spec.oauth.is_some())
            .collect()
    }
}

/// Internal storage for dynamically registered custom providers.
#[derive(Debug, Default)]
struct CustomProviderStore {
    providers: Vec<ProviderSpec>,
    by_id: HashMap<String, usize>,
    by_alias: HashMap<String, usize>,
}

impl CustomProviderStore {
    fn rebuild_indexes(&mut self) {
        self.by_id.clear();
        self.by_alias.clear();
        for (idx, spec) in self.providers.iter().enumerate() {
            self.by_id.insert(normalize_key(&spec.id), idx);
            for alias in &spec.aliases {
                let key = normalize_key(alias);
                if !key.is_empty() {
                    self.by_alias.entry(key).or_insert(idx);
                }
            }
        }
    }

    fn upsert(&mut self, spec: ProviderSpec) -> ProviderSpec {
        let key = normalize_key(&spec.id);
        if let Some(&existing_idx) = self.by_id.get(&key) {
            self.providers[existing_idx] = spec.clone();
        } else {
            self.providers.push(spec.clone());
        }
        self.rebuild_indexes();
        spec
    }

    fn remove(&mut self, id: &str) -> Option<ProviderSpec> {
        let key = normalize_key(id);
        let idx = self.by_id.get(&key).copied()?;
        let removed = self.providers.remove(idx);
        self.rebuild_indexes();
        Some(removed)
    }

    fn get(&self, key: &str) -> Option<&ProviderSpec> {
        let idx = self
            .by_id
            .get(key)
            .or_else(|| self.by_alias.get(key))
            .copied()?;
        self.providers.get(idx)
    }

    fn allocate_unique_id(&self, base_id: &str, base_registry: &ProviderRegistry) -> String {
        if base_registry.get(base_id).is_none() && self.get(&normalize_key(base_id)).is_none() {
            return base_id.to_string();
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base_id}-{suffix}");
            if base_registry.get(&candidate).is_none()
                && self.get(&normalize_key(&candidate)).is_none()
            {
                return candidate;
            }
            suffix += 1;
        }
    }
}

/// Thread-safe provider registry combining the immutable built-in catalog with
/// dynamically registered custom compatible provider nodes (`openai-compatible-chat-*`,
/// `openai-compatible-responses-*`, `anthropic-compatible-*`, `custom-compatible-*`).
#[derive(Debug)]
pub struct DynamicProviderRegistry {
    base: &'static ProviderRegistry,
    custom: RwLock<CustomProviderStore>,
}

impl Default for DynamicProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DynamicProviderRegistry {
    /// Create a new dynamic registry backed by `ProviderRegistry::global()`.
    pub fn new() -> Self {
        Self::with_base(ProviderRegistry::global())
    }

    /// Create a dynamic registry backed by a custom static base registry.
    pub fn with_base(base: &'static ProviderRegistry) -> Self {
        Self {
            base,
            custom: RwLock::new(CustomProviderStore::default()),
        }
    }

    /// Access the underlying immutable built-in catalog.
    pub fn base(&self) -> &'static ProviderRegistry {
        self.base
    }

    /// Total count of built-in + custom providers (excluding overwritten IDs).
    pub fn len(&self) -> usize {
        self.all().len()
    }

    /// Returns `true` if no providers exist in either built-in or custom storage.
    pub fn is_empty(&self) -> bool {
        self.base.is_empty() && self.custom.read().providers.is_empty()
    }

    /// Lookup a provider by canonical ID or alias, giving custom registrations precedence.
    pub fn get(&self, id_or_alias: &str) -> Option<ProviderSpec> {
        let key = normalize_key(id_or_alias);
        if key.is_empty() {
            return None;
        }
        {
            let guard = self.custom.read();
            if let Some(spec) = guard.get(&key) {
                return Some(spec.clone());
            }
        }
        self.base.get(&key).cloned()
    }

    /// Return all providers (built-in + custom, with custom specs overriding matching IDs).
    pub fn all(&self) -> Vec<ProviderSpec> {
        let guard = self.custom.read();
        let mut out = Vec::with_capacity(self.base.len() + guard.providers.len());
        for spec in self.base.all() {
            let key = normalize_key(&spec.id);
            if !guard.by_id.contains_key(&key) {
                out.push(spec.clone());
            }
        }
        out.extend(guard.providers.iter().cloned());
        out
    }

    /// Return only dynamically registered custom providers.
    pub fn custom_providers(&self) -> Vec<ProviderSpec> {
        self.custom.read().providers.clone()
    }

    /// Search across both built-in and custom providers with relevance ranking.
    pub fn search(
        &self,
        query: &str,
        category: Option<ProviderCategory>,
        auth_kind: Option<AuthKind>,
        free_only: bool,
    ) -> Vec<ProviderSpec> {
        let q = query.trim().to_ascii_lowercase();
        let tokens: Vec<&str> = q.split_whitespace().collect();
        let all = self.all();

        let mut scored: Vec<(u32, ProviderSpec)> = all
            .into_iter()
            .filter(|spec| matches_filters(spec, category, auth_kind, free_only))
            .filter_map(|spec| {
                if q.is_empty() {
                    Some((0, spec))
                } else {
                    let score = relevance_score(&spec, &q, &tokens);
                    (score > 0).then_some((score, spec))
                }
            })
            .collect();

        if !q.is_empty() {
            scored.sort_by(|(score_a, a), (score_b, b)| {
                score_b
                    .cmp(score_a)
                    .then_with(|| a.id.len().cmp(&b.id.len()))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }

        scored.into_iter().map(|(_, spec)| spec).collect()
    }

    /// Return all providers (built-in + custom) matching the given category.
    pub fn by_category(&self, cat: ProviderCategory) -> Vec<ProviderSpec> {
        self.all()
            .into_iter()
            .filter(|spec| spec.category == cat)
            .collect()
    }

    /// Return counts of providers (built-in + custom) grouped by category.
    pub fn category_counts(&self) -> IndexMap<ProviderCategory, usize> {
        let all = self.all();
        count_by_category(all.iter())
    }

    /// Find all built-in and custom providers advertising `model_id`.
    pub fn find_providers_for_model(&self, model_id: &str) -> Vec<ProviderSpec> {
        let needle = normalize_key(model_id);
        if needle.is_empty() {
            return Vec::new();
        }
        let leaf = model_leaf_key(&needle);

        let mut exact_matches = Vec::new();
        let mut leaf_matches = Vec::new();
        let mut seen_ids = HashSet::new();

        // Check custom providers first so user-defined compatible nodes appear promptly.
        {
            let guard = self.custom.read();
            for spec in &guard.providers {
                let mut is_exact = false;
                let mut is_leaf = false;
                for m in &spec.default_models {
                    let m_lower = normalize_key(m);
                    if m_lower == needle {
                        is_exact = true;
                        break;
                    }
                    if !leaf.is_empty() && model_leaf_key(&m_lower) == leaf {
                        is_leaf = true;
                    }
                }
                if is_exact && seen_ids.insert(normalize_key(&spec.id)) {
                    exact_matches.push(spec.clone());
                } else if is_leaf && seen_ids.insert(normalize_key(&spec.id)) {
                    leaf_matches.push(spec.clone());
                }
            }
        }

        for spec in self.base.find_providers_for_model(model_id) {
            let key = normalize_key(&spec.id);
            if seen_ids.insert(key) {
                let is_exact = spec
                    .default_models
                    .iter()
                    .any(|m| normalize_key(m) == needle);
                if is_exact {
                    exact_matches.push(spec.clone());
                } else {
                    leaf_matches.push(spec.clone());
                }
            }
        }

        exact_matches.extend(leaf_matches);
        exact_matches
    }

    /// Return all `(provider, model)` entries across built-in and custom providers.
    pub fn all_models(&self) -> Vec<CatalogModelEntry> {
        let all = self.all();
        collect_models(all.iter())
    }

    /// Insert or update an arbitrary custom `ProviderSpec`.
    pub fn register_custom(&self, spec: ProviderSpec) -> ProviderSpec {
        self.custom.write().upsert(spec)
    }

    /// Remove a previously registered custom provider by canonical ID.
    pub fn unregister_custom(&self, id: &str) -> Option<ProviderSpec> {
        self.custom.write().remove(id)
    }

    /// Register a custom OpenAI Chat Completions compatible node (`openai-compatible-chat-*`).
    pub fn register_custom_openai_compatible(
        &self,
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key_header: Option<String>,
        models: Vec<String>,
    ) -> ProviderSpec {
        let name = name.into();
        let base_url = base_url.into();
        let slug = slugify(&name);
        let (auth_kind, auth_header) = classify_custom_auth_header(api_key_header);

        let mut guard = self.custom.write();
        let id = guard.allocate_unique_id(&format!("openai-compatible-chat-{slug}"), self.base);
        let aliases = build_custom_aliases(&slug, &id, self.base, &guard);
        let models_url = derive_models_url(&base_url, WireFormat::OpenAiChat);

        let spec = ProviderSpec {
            id,
            name: name.clone(),
            aliases,
            category: ProviderCategory::Custom,
            auth_kind,
            wire_format: WireFormat::OpenAiChat,
            base_url: base_url.trim().to_string(),
            models_url,
            default_models: models,
            capabilities: vec![
                Capability::Chat,
                Capability::Streaming,
                Capability::Tools,
                Capability::JsonMode,
            ],
            auth_header,
            extra_headers: IndexMap::new(),
            oauth: None,
            icon_slug: "openai".to_string(),
            website: None,
            sources: vec!["custom".to_string()],
            free_tier: false,
            description: format!("Custom OpenAI Chat compatible provider ({name})"),
        };

        guard.upsert(spec)
    }

    /// Register a custom OpenAI Responses API compatible node (`openai-compatible-responses-*`).
    pub fn register_custom_openai_responses_compatible(
        &self,
        name: impl Into<String>,
        base_url: impl Into<String>,
        api_key_header: Option<String>,
        models: Vec<String>,
    ) -> ProviderSpec {
        let name = name.into();
        let base_url = base_url.into();
        let slug = slugify(&name);
        let (auth_kind, auth_header) = classify_custom_auth_header(api_key_header);

        let mut guard = self.custom.write();
        let id =
            guard.allocate_unique_id(&format!("openai-compatible-responses-{slug}"), self.base);
        let aliases = build_custom_aliases(&slug, &id, self.base, &guard);
        let models_url = derive_models_url(&base_url, WireFormat::OpenAiResponses);

        let spec = ProviderSpec {
            id,
            name: name.clone(),
            aliases,
            category: ProviderCategory::Custom,
            auth_kind,
            wire_format: WireFormat::OpenAiResponses,
            base_url: base_url.trim().to_string(),
            models_url,
            default_models: models,
            capabilities: vec![
                Capability::Chat,
                Capability::Streaming,
                Capability::Tools,
                Capability::Reasoning,
                Capability::JsonMode,
            ],
            auth_header,
            extra_headers: IndexMap::new(),
            oauth: None,
            icon_slug: "openai".to_string(),
            website: None,
            sources: vec!["custom".to_string()],
            free_tier: false,
            description: format!("Custom OpenAI Responses compatible provider ({name})"),
        };

        guard.upsert(spec)
    }

    /// Register a custom Anthropic Messages API compatible node (`anthropic-compatible-*`).
    pub fn register_custom_anthropic_compatible(
        &self,
        name: impl Into<String>,
        base_url: impl Into<String>,
        models: Vec<String>,
    ) -> ProviderSpec {
        let name = name.into();
        let base_url = base_url.into();
        let slug = slugify(&name);

        let mut guard = self.custom.write();
        let id = guard.allocate_unique_id(&format!("anthropic-compatible-{slug}"), self.base);
        let aliases = build_custom_aliases(&slug, &id, self.base, &guard);
        let models_url = derive_models_url(&base_url, WireFormat::AnthropicMessages);

        let mut extra_headers = IndexMap::new();
        extra_headers.insert("anthropic-version".to_string(), "2023-06-01".to_string());

        let spec = ProviderSpec {
            id,
            name: name.clone(),
            aliases,
            category: ProviderCategory::Custom,
            auth_kind: AuthKind::XApiKey,
            wire_format: WireFormat::AnthropicMessages,
            base_url: base_url.trim().to_string(),
            models_url,
            default_models: models,
            capabilities: vec![
                Capability::Chat,
                Capability::Streaming,
                Capability::Tools,
                Capability::Vision,
                Capability::Reasoning,
                Capability::PromptCaching,
            ],
            auth_header: Some("x-api-key".to_string()),
            extra_headers,
            oauth: None,
            icon_slug: "anthropic".to_string(),
            website: None,
            sources: vec!["custom".to_string()],
            free_tier: false,
            description: format!("Custom Anthropic Messages compatible provider ({name})"),
        };

        guard.upsert(spec)
    }

    /// Register a custom node with arbitrary wire format, auth mechanism, and headers (`custom-compatible-*`).
    #[allow(clippy::too_many_arguments)]
    pub fn register_custom_compatible(
        &self,
        name: impl Into<String>,
        base_url: impl Into<String>,
        wire_format: WireFormat,
        auth_kind: AuthKind,
        auth_header: Option<String>,
        extra_headers: IndexMap<String, String>,
        models: Vec<String>,
    ) -> ProviderSpec {
        let name = name.into();
        let base_url = base_url.into();
        let slug = slugify(&name);

        let mut guard = self.custom.write();
        let id = guard.allocate_unique_id(&format!("custom-compatible-{slug}"), self.base);
        let aliases = build_custom_aliases(&slug, &id, self.base, &guard);
        let models_url = derive_models_url(&base_url, wire_format);

        let spec = ProviderSpec {
            id,
            name: name.clone(),
            aliases,
            category: ProviderCategory::Custom,
            auth_kind,
            wire_format,
            base_url: base_url.trim().to_string(),
            models_url,
            default_models: models,
            capabilities: vec![Capability::Chat, Capability::Streaming, Capability::Tools],
            auth_header,
            extra_headers,
            oauth: None,
            icon_slug: "custom".to_string(),
            website: None,
            sources: vec!["custom".to_string()],
            free_tier: false,
            description: format!("Custom compatible provider ({name})"),
        };

        guard.upsert(spec)
    }
}

/// Infer a synthetic `ProviderSpec` for well-known custom provider ID prefixes
/// (`openai-compatible-chat-*`, `openai-compatible-responses-*`, `anthropic-compatible-*`,
/// `custom-compatible-*`) when resolving an account whose ID is not in the static catalog.
pub fn infer_custom_provider_spec(
    provider_id: &str,
    base_url: &str,
    wire_format_override: Option<WireFormat>,
    models: Vec<String>,
) -> Option<ProviderSpec> {
    let trimmed = provider_id.trim();
    let lower = trimmed.to_ascii_lowercase();

    let (wire_format, auth_kind, auth_header, extra_headers, icon_slug, label_prefix) =
        if lower.starts_with("openai-compatible-chat-") {
            (
                wire_format_override.unwrap_or(WireFormat::OpenAiChat),
                AuthKind::Bearer,
                Some("Authorization".to_string()),
                IndexMap::new(),
                "openai",
                "Custom OpenAI Chat",
            )
        } else if lower.starts_with("openai-compatible-responses-") {
            (
                wire_format_override.unwrap_or(WireFormat::OpenAiResponses),
                AuthKind::Bearer,
                Some("Authorization".to_string()),
                IndexMap::new(),
                "openai",
                "Custom OpenAI Responses",
            )
        } else if lower.starts_with("anthropic-compatible-") {
            let mut hdrs = IndexMap::new();
            hdrs.insert("anthropic-version".to_string(), "2023-06-01".to_string());
            (
                wire_format_override.unwrap_or(WireFormat::AnthropicMessages),
                AuthKind::XApiKey,
                Some("x-api-key".to_string()),
                hdrs,
                "anthropic",
                "Custom Anthropic",
            )
        } else if lower.starts_with("custom-compatible-") {
            (
                wire_format_override.unwrap_or(WireFormat::OpenAiChat),
                AuthKind::Bearer,
                Some("Authorization".to_string()),
                IndexMap::new(),
                "custom",
                "Custom Provider",
            )
        } else {
            return None;
        };

    Some(ProviderSpec {
        id: trimmed.to_string(),
        name: trimmed.to_string(),
        aliases: Vec::new(),
        category: ProviderCategory::Custom,
        auth_kind,
        wire_format,
        base_url: base_url.trim().to_string(),
        models_url: derive_models_url(base_url, wire_format),
        default_models: models,
        capabilities: vec![Capability::Chat, Capability::Streaming, Capability::Tools],
        auth_header,
        extra_headers,
        oauth: None,
        icon_slug: icon_slug.to_string(),
        website: None,
        sources: vec!["custom".to_string()],
        free_tier: false,
        description: format!("{label_prefix} node ({trimmed})"),
    })
}

// ── Internal helpers ───────────────────────────────────────────────────────────

fn normalize_key(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

fn model_leaf_key(lower_model: &str) -> &str {
    let after_slash = lower_model
        .rsplit_once('/')
        .map_or(lower_model, |(_, tail)| tail);
    after_slash
        .split_once(':')
        .map_or(after_slash, |(head, _)| head)
}

fn matches_filters(
    spec: &ProviderSpec,
    category: Option<ProviderCategory>,
    auth_kind: Option<AuthKind>,
    free_only: bool,
) -> bool {
    if let Some(cat) = category
        && spec.category != cat
    {
        return false;
    }
    if let Some(ak) = auth_kind
        && spec.auth_kind != ak
    {
        return false;
    }
    !(free_only && !spec.free_tier)
}

/// Compute relevance score for search queries.
/// Higher is better; `0` means no match.
fn relevance_score(spec: &ProviderSpec, query_lower: &str, tokens: &[&str]) -> u32 {
    let id_lower = spec.id.to_ascii_lowercase();
    let name_lower = spec.name.to_ascii_lowercase();

    // Tier 1: exact canonical ID match
    if id_lower == query_lower {
        return 1000;
    }

    // Tier 2: exact alias match
    if spec
        .aliases
        .iter()
        .any(|a| a.eq_ignore_ascii_case(query_lower))
    {
        return 950;
    }

    // Tier 3: exact name match
    if name_lower == query_lower {
        return 900;
    }

    // Tier 4: prefix matches
    if id_lower.starts_with(query_lower) {
        return 850;
    }
    if spec
        .aliases
        .iter()
        .any(|a| a.to_ascii_lowercase().starts_with(query_lower))
    {
        return 800;
    }
    if name_lower.starts_with(query_lower) {
        return 750;
    }

    // Tier 5: substring matches on ID / alias / name
    if id_lower.contains(query_lower) {
        return 700;
    }
    if spec
        .aliases
        .iter()
        .any(|a| a.to_ascii_lowercase().contains(query_lower))
    {
        return 660;
    }
    if name_lower.contains(query_lower) {
        return 620;
    }

    // Tier 6: model ID matches (exact > prefix > substring)
    let mut best_model_score = 0u32;
    for model in &spec.default_models {
        let m_lower = model.to_ascii_lowercase();
        if m_lower == query_lower || model_leaf_key(&m_lower) == query_lower {
            best_model_score = best_model_score.max(550);
            break;
        } else if m_lower.starts_with(query_lower)
            || model_leaf_key(&m_lower).starts_with(query_lower)
        {
            best_model_score = best_model_score.max(480);
        } else if m_lower.contains(query_lower) {
            best_model_score = best_model_score.max(420);
        }
    }
    if best_model_score > 0 {
        return best_model_score;
    }

    // Tier 7: description match
    let desc_lower = spec.description.to_ascii_lowercase();
    if desc_lower.contains(query_lower) {
        return 250;
    }

    // Tier 8: multi-token match across combined searchable fields
    if tokens.len() > 1 {
        let all_match = tokens.iter().all(|tok| {
            id_lower.contains(tok)
                || name_lower.contains(tok)
                || desc_lower.contains(tok)
                || spec
                    .aliases
                    .iter()
                    .any(|a| a.to_ascii_lowercase().contains(tok))
                || spec
                    .default_models
                    .iter()
                    .any(|m| m.to_ascii_lowercase().contains(tok))
        });
        if all_match {
            return 150;
        }
    }

    0
}

const ORDERED_CATEGORIES: [ProviderCategory; 15] = [
    ProviderCategory::OAuth,
    ProviderCategory::Free,
    ProviderCategory::FreeTier,
    ProviderCategory::ApiKey,
    ProviderCategory::WebCookie,
    ProviderCategory::Local,
    ProviderCategory::Search,
    ProviderCategory::Audio,
    ProviderCategory::Image,
    ProviderCategory::Video,
    ProviderCategory::Embedding,
    ProviderCategory::CloudAgent,
    ProviderCategory::UpstreamProxy,
    ProviderCategory::Custom,
    ProviderCategory::System,
];

fn count_by_category<'a>(
    specs: impl Iterator<Item = &'a ProviderSpec>,
) -> IndexMap<ProviderCategory, usize> {
    let mut raw_counts: HashMap<ProviderCategory, usize> = HashMap::new();
    for spec in specs {
        *raw_counts.entry(spec.category).or_insert(0) += 1;
    }

    let mut ordered = IndexMap::new();
    for cat in ORDERED_CATEGORIES {
        if let Some(&count) = raw_counts.get(&cat)
            && count > 0
        {
            ordered.insert(cat, count);
        }
    }
    ordered
}

fn collect_models<'a>(specs: impl Iterator<Item = &'a ProviderSpec>) -> Vec<CatalogModelEntry> {
    let mut entries = Vec::new();
    for spec in specs {
        for model in &spec.default_models {
            entries.push(CatalogModelEntry {
                provider_id: spec.id.clone(),
                provider_name: spec.name.clone(),
                model_id: model.clone(),
                wire_format: spec.wire_format,
                free_tier: spec.free_tier,
            });
        }
    }
    entries
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "node".to_string()
    } else {
        trimmed.to_string()
    }
}

fn classify_custom_auth_header(api_key_header: Option<String>) -> (AuthKind, Option<String>) {
    match api_key_header {
        None => (AuthKind::Bearer, Some("Authorization".to_string())),
        Some(hdr) => {
            let trimmed = hdr.trim();
            if trimmed.is_empty() {
                (AuthKind::NoAuth, None)
            } else if trimmed.eq_ignore_ascii_case("authorization") {
                (AuthKind::Bearer, Some("Authorization".to_string()))
            } else if trimmed.eq_ignore_ascii_case("x-api-key") {
                (AuthKind::XApiKey, Some(trimmed.to_string()))
            } else if trimmed.eq_ignore_ascii_case("api-key") {
                (AuthKind::ApiKey, Some(trimmed.to_string()))
            } else {
                (AuthKind::CustomHeader, Some(trimmed.to_string()))
            }
        }
    }
}

fn build_custom_aliases(
    slug: &str,
    canonical_id: &str,
    base_registry: &ProviderRegistry,
    store: &CustomProviderStore,
) -> Vec<String> {
    let key = normalize_key(slug);
    if key.is_empty()
        || key == normalize_key(canonical_id)
        || base_registry.get(&key).is_some()
        || store.get(&key).is_some()
    {
        Vec::new()
    } else {
        vec![slug.to_string()]
    }
}

pub(crate) fn derive_models_url(base_url: &str, wire_format: WireFormat) -> Option<String> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }

    let path = parsed.path().trim_end_matches('/').to_string();
    let new_path = match wire_format {
        WireFormat::Ollama => {
            let root = path
                .strip_suffix("/api/chat")
                .or_else(|| path.strip_suffix("/v1"))
                .or_else(|| path.strip_suffix("/api"))
                .unwrap_or(&path);
            format!("{root}/api/tags")
        }
        WireFormat::Gemini => {
            if path.ends_with("/models") {
                path
            } else if path.is_empty() {
                "/v1beta/models".to_string()
            } else {
                format!("{path}/models")
            }
        }
        WireFormat::AnthropicMessages => {
            if let Some(prefix) = path.strip_suffix("/messages") {
                format!("{prefix}/models")
            } else if path.ends_with("/models") {
                path
            } else if path.is_empty() {
                "/v1/models".to_string()
            } else if path.ends_with("/v1") || path.ends_with("/v1beta") {
                format!("{path}/models")
            } else {
                format!("{path}/v1/models")
            }
        }
        WireFormat::OpenAiChat | WireFormat::OpenAiResponses | WireFormat::Codex => {
            if let Some(prefix) = path.strip_suffix("/chat/completions") {
                format!("{prefix}/models")
            } else if let Some(prefix) = path.strip_suffix("/responses") {
                format!("{prefix}/models")
            } else if path.ends_with("/models") {
                path
            } else if path.is_empty() {
                "/v1/models".to_string()
            } else {
                format!("{path}/models")
            }
        }
        _ => return None,
    };

    parsed.set_path(&new_path);
    parsed.set_query(None);
    Some(parsed.to_string())
}
