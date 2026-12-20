//! Safe, opt-in local credential and runtime discovery from standard well-known
//! environment variables and local Ollama / LM Studio endpoints.

use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ur_core::ProviderAccountConfig;

use crate::catalog::ProviderRegistry;
use crate::headers::extract_models_from_body;

/// Default local Ollama server address.
pub const DEFAULT_OLLAMA_HOST: &str = "http://127.0.0.1:11434";

/// Default local LM Studio server address.
pub const DEFAULT_LM_STUDIO_HOST: &str = "http://127.0.0.1:1234";

/// Fast timeout for localhost runtime probes so opt-in discovery never stalls.
const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How an environment variable maps onto a provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EnvVarKind {
    ApiKey,
    HostUrl,
}

/// Static mapping from a well-known environment variable to a canonical catalog provider ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvVarMapping {
    pub env_var: &'static str,
    pub provider_id: &'static str,
    pub kind: EnvVarKind,
}

/// Complete table of standard well-known environment variables scanned during local discovery.
pub const WELL_KNOWN_ENV_VARS: &[EnvVarMapping] = &[
    EnvVarMapping {
        env_var: "ANTHROPIC_API_KEY",
        provider_id: "anthropic",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "OPENAI_API_KEY",
        provider_id: "openai",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "GEMINI_API_KEY",
        provider_id: "gemini",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "GOOGLE_API_KEY",
        provider_id: "gemini",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "DEEPSEEK_API_KEY",
        provider_id: "deepseek",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "OPENROUTER_API_KEY",
        provider_id: "openrouter",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "GROQ_API_KEY",
        provider_id: "groq",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "XAI_API_KEY",
        provider_id: "xai",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "MISTRAL_API_KEY",
        provider_id: "mistral",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "TOGETHER_API_KEY",
        provider_id: "together",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "FIREWORKS_API_KEY",
        provider_id: "fireworks",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "CEREBRAS_API_KEY",
        provider_id: "cerebras",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "PERPLEXITY_API_KEY",
        provider_id: "perplexity",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "COHERE_API_KEY",
        provider_id: "cohere",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "NVIDIA_API_KEY",
        provider_id: "nvidia",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "HF_TOKEN",
        provider_id: "huggingface",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "HUGGINGFACE_API_KEY",
        provider_id: "huggingface",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "SILICONFLOW_API_KEY",
        provider_id: "siliconflow",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "MOONSHOT_API_KEY",
        provider_id: "moonshot",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "KIMI_API_KEY",
        provider_id: "kimi",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "GLM_API_KEY",
        provider_id: "glm",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "ZHIPU_API_KEY",
        provider_id: "glm",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "MINIMAX_API_KEY",
        provider_id: "minimax",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "SAMBANOVA_API_KEY",
        provider_id: "sambanova",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "NEBIUS_API_KEY",
        provider_id: "nebius",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "HYPERBOLIC_API_KEY",
        provider_id: "hyperbolic",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "NOVITA_API_KEY",
        provider_id: "novita",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "REPLICATE_API_TOKEN",
        provider_id: "replicate",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "VOYAGE_API_KEY",
        provider_id: "voyage-ai",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "BRAVE_API_KEY",
        provider_id: "brave-search",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "TAVILY_API_KEY",
        provider_id: "tavily-search",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "EXA_API_KEY",
        provider_id: "exa-search",
        kind: EnvVarKind::ApiKey,
    },
    EnvVarMapping {
        env_var: "OLLAMA_HOST",
        provider_id: "ollama-local",
        kind: EnvVarKind::HostUrl,
    },
    EnvVarMapping {
        env_var: "LM_STUDIO_HOST",
        provider_id: "lm-studio",
        kind: EnvVarKind::HostUrl,
    },
    EnvVarMapping {
        env_var: "LMSTUDIO_HOST",
        provider_id: "lm-studio",
        kind: EnvVarKind::HostUrl,
    },
];

/// Mechanism through which a local credential or runtime was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscoverySource {
    EnvVar,
    LocalOllama,
    LocalLmStudio,
}

/// Candidate provider credential or local runtime discovered on the host machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredCredential {
    pub provider_id: String,
    pub provider_name: String,
    pub source: DiscoverySource,
    /// Human-readable origin (e.g. `"env:ANTHROPIC_API_KEY"` or `"http://127.0.0.1:11434"`).
    pub source_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url_override: Option<String>,
    #[serde(default)]
    pub discovered_models: Vec<String>,
}

impl DiscoveredCredential {
    /// Convert this discovery into a ready-to-save `ProviderAccountConfig` containing
    /// the resolved credential value.
    pub fn to_account_config(&self) -> ProviderAccountConfig {
        ProviderAccountConfig {
            id: format!("discovered-{}", self.provider_id),
            provider_id: self.provider_id.clone(),
            label: format!("{} (Auto-discovered)", self.provider_name),
            enabled: true,
            api_key: self.api_key.clone(),
            base_url_override: self.base_url_override.clone(),
            models: self.discovered_models.clone(),
            ..ProviderAccountConfig::default()
        }
    }

    /// Convert this discovery into a secret-free `ProviderAccountConfig` that references
    /// the originating environment variable via `${ENV_VAR}` syntax when available.
    pub fn to_env_ref_account_config(&self) -> ProviderAccountConfig {
        let mut cfg = self.to_account_config();
        if self.source == DiscoverySource::EnvVar
            && self.api_key.is_some()
            && let Some(var_name) = &self.env_var_name
        {
            cfg.api_key = Some(format!("${{{var_name}}}"));
        }
        cfg
    }

    /// Return a safe redacted preview of the API key suitable for terminal or UI display.
    pub fn masked_api_key(&self) -> Option<String> {
        let key = self.api_key.as_deref()?;
        let chars: Vec<char> = key.chars().collect();
        if chars.len() <= 8 {
            Some("****".to_string())
        } else {
            let prefix: String = chars[..4].iter().collect();
            let suffix: String = chars[chars.len() - 4..].iter().collect();
            Some(format!("{prefix}...{suffix}"))
        }
    }
}

/// Non-destructive, opt-in discovery of local provider credentials and localhost inference servers.
pub struct LocalCredentialDiscovery;

impl LocalCredentialDiscovery {
    /// Return the table of well-known environment variable mappings.
    pub fn well_known_env_vars() -> &'static [EnvVarMapping] {
        WELL_KNOWN_ENV_VARS
    }

    /// Discover credentials from the current process environment (`std::env::var`).
    pub fn discover_from_env() -> Vec<DiscoveredCredential> {
        Self::discover_from_env_with(|key| std::env::var(key).ok())
    }

    /// Discover credentials using a custom environment lookup function (deterministic & test-friendly).
    pub fn discover_from_env_with<F>(lookup: F) -> Vec<DiscoveredCredential>
    where
        F: Fn(&str) -> Option<String>,
    {
        let registry = ProviderRegistry::global();
        let mut seen_providers = HashSet::new();
        let mut results = Vec::new();

        for mapping in WELL_KNOWN_ENV_VARS {
            let Some(raw_val) = lookup(mapping.env_var) else {
                continue;
            };
            let trimmed = raw_val.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !seen_providers.insert(mapping.provider_id) {
                continue;
            }

            let provider_name = registry
                .get(mapping.provider_id)
                .map(|spec| spec.name.clone())
                .unwrap_or_else(|| mapping.provider_id.to_string());

            let (api_key, base_url_override) = match mapping.kind {
                EnvVarKind::ApiKey => (Some(trimmed.to_string()), None),
                EnvVarKind::HostUrl => (
                    None,
                    Some(normalize_local_host_url(trimmed, mapping.provider_id)),
                ),
            };

            results.push(DiscoveredCredential {
                provider_id: mapping.provider_id.to_string(),
                provider_name,
                source: DiscoverySource::EnvVar,
                source_detail: format!("env:{}", mapping.env_var),
                env_var_name: Some(mapping.env_var.to_string()),
                api_key,
                base_url_override,
                discovered_models: Vec::new(),
            });
        }

        results
    }

    /// Non-destructively probe a local Ollama server (`/api/tags`) to verify reachability
    /// and list locally pulled models.
    pub async fn probe_ollama(
        client: &reqwest::Client,
        host_override: Option<&str>,
    ) -> Option<DiscoveredCredential> {
        let env_host = std::env::var("OLLAMA_HOST").ok();
        let raw_host = host_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| env_host.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or(DEFAULT_OLLAMA_HOST);

        let base = normalize_local_root(raw_host);
        let tags_url = format!("{base}/api/tags");

        let resp = client
            .get(&tags_url)
            .timeout(LOCAL_PROBE_TIMEOUT)
            .send()
            .await
            .ok()?;

        if !resp.status().is_success() {
            return None;
        }

        let body = resp.text().await.unwrap_or_default();
        let models = extract_models_from_body(&body);
        let provider_name = ProviderRegistry::global()
            .get("ollama-local")
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Ollama (Local)".to_string());

        Some(DiscoveredCredential {
            provider_id: "ollama-local".to_string(),
            provider_name,
            source: DiscoverySource::LocalOllama,
            source_detail: base.clone(),
            env_var_name: None,
            api_key: None,
            base_url_override: Some(base),
            discovered_models: models,
        })
    }

    /// Non-destructively probe a local LM Studio server (`/v1/models`) to verify reachability
    /// and list loaded models.
    pub async fn probe_lm_studio(
        client: &reqwest::Client,
        host_override: Option<&str>,
    ) -> Option<DiscoveredCredential> {
        let env_host = std::env::var("LM_STUDIO_HOST")
            .ok()
            .or_else(|| std::env::var("LMSTUDIO_HOST").ok());
        let raw_host = host_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| env_host.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or(DEFAULT_LM_STUDIO_HOST);

        let root = normalize_local_root(raw_host);
        let v1_base = if root.ends_with("/v1") {
            root.clone()
        } else {
            format!("{root}/v1")
        };
        let models_url = format!("{v1_base}/models");

        let resp = client
            .get(&models_url)
            .timeout(LOCAL_PROBE_TIMEOUT)
            .send()
            .await
            .ok()?;

        if !resp.status().is_success() {
            return None;
        }

        let body = resp.text().await.unwrap_or_default();
        let models = extract_models_from_body(&body);
        let provider_name = ProviderRegistry::global()
            .get("lm-studio")
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "LM Studio".to_string());

        Some(DiscoveredCredential {
            provider_id: "lm-studio".to_string(),
            provider_name,
            source: DiscoverySource::LocalLmStudio,
            source_detail: v1_base.clone(),
            env_var_name: None,
            api_key: None,
            base_url_override: Some(v1_base),
            discovered_models: models,
        })
    }

    /// Run environment discovery and optionally probe localhost Ollama & LM Studio servers.
    ///
    /// Local network probes only run when `probe_local_servers` is explicitly `true`.
    pub async fn discover_all(
        client: &reqwest::Client,
        probe_local_servers: bool,
    ) -> Vec<DiscoveredCredential> {
        let mut results = Self::discover_from_env();
        if !probe_local_servers {
            return results;
        }

        let (ollama_res, lm_studio_res) = tokio::join!(
            Self::probe_ollama(client, None),
            Self::probe_lm_studio(client, None)
        );

        for probed in [ollama_res, lm_studio_res].into_iter().flatten() {
            if let Some(existing) = results
                .iter_mut()
                .find(|entry| entry.provider_id == probed.provider_id)
            {
                if existing.discovered_models.is_empty() {
                    existing.discovered_models = probed.discovered_models;
                }
                if existing.base_url_override.is_none() {
                    existing.base_url_override = probed.base_url_override;
                }
            } else {
                results.push(probed);
            }
        }

        results
    }
}

fn normalize_local_root(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    with_scheme
        .strip_suffix("/api/tags")
        .or_else(|| with_scheme.strip_suffix("/api/chat"))
        .or_else(|| with_scheme.strip_suffix("/v1/models"))
        .unwrap_or(&with_scheme)
        .trim_end_matches('/')
        .to_string()
}

fn normalize_local_host_url(raw: &str, provider_id: &str) -> String {
    let root = normalize_local_root(raw);
    if provider_id == "lm-studio" && !root.ends_with("/v1") {
        format!("{root}/v1")
    } else {
        root
    }
}
