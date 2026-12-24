//! Provider catalog, dynamic compatible node registry, OAuth 2.0 PKCE & Device Code flows,
//! upstream request/header resolution, connectivity probing, and local credential discovery
//! for **Ultimate Router** (`ur-providers`).

pub mod auth;
pub mod catalog;
pub mod headers;
pub mod icons;
pub mod local_import;
mod tencent_login;

#[cfg(test)]
mod tests;

// Flat convenience re-exports for downstream crates
pub use auth::{
    DEFAULT_OAUTH_CALLBACK_PORT, DeviceCodePollStatus, DeviceCodeResponse, OAuthLoginFlow,
    OAuthTokenResponse, PkceChallenge, apply_token_to_account, build_pkce_authorize_url,
    compute_pkce_s256_challenge, default_redirect_uri, exchange_oauth_code, generate_oauth_state,
    generate_pkce_verifier, is_token_expiring_soon, poll_device_code_once, poll_device_code_token,
    refresh_oauth_token, start_device_code_flow,
};
pub use catalog::{
    CatalogModelEntry, ConfiguredModelProvider, DynamicProviderRegistry, OAuthMetadata,
    ProviderRegistry, ProviderSpec, configured_model_providers, infer_custom_provider_spec,
};
pub use headers::{
    ConnectionTestResult, ResolvedUpstreamRequest, resolve_upstream_request,
    test_provider_connection,
};
pub use local_import::{
    DEFAULT_LM_STUDIO_HOST, DEFAULT_OLLAMA_HOST, DiscoveredCredential, DiscoverySource, EnvVarKind,
    EnvVarMapping, LocalCredentialDiscovery, WELL_KNOWN_ENV_VARS,
};
