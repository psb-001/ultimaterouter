//! Real OAuth 2.0 PKCE (RFC 7636 S256), token exchange/refresh, and
//! Device Authorization Grant (RFC 8628) client flows.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ur_core::{AuthKind, ProviderAccountConfig, UrError, UrResult};

use crate::catalog::{OAuthMetadata, ProviderSpec};

/// Default loopback callback port used when a provider does not specify one.
pub const DEFAULT_OAUTH_CALLBACK_PORT: u16 = 8085;

/// Default RFC 8628 device polling interval (in seconds).
const DEFAULT_DEVICE_INTERVAL_SECS: u64 = 5;

/// Default RFC 8628 device code expiration window (in seconds).
const DEFAULT_DEVICE_EXPIRES_IN_SECS: u64 = 900;

/// Generated RFC 7636 PKCE challenge material and ready-to-open authorization URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PkceChallenge {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
    pub authorize_url: String,
}

/// Normalized OAuth 2.0 token response returned by code exchange, refresh, or device polling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
}

/// RFC 8628 Device Authorization response prompting the user to complete verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    #[serde(alias = "verification_url")]
    pub verification_uri: String,
    #[serde(
        default,
        alias = "verification_url_complete",
        skip_serializing_if = "Option::is_none"
    )]
    pub verification_uri_complete: Option<String>,
    #[serde(default = "default_device_expires_in")]
    pub expires_in: u64,
    #[serde(default = "default_device_interval")]
    pub interval: u64,
}

/// Outcome of a single non-blocking RFC 8628 device token poll step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCodePollStatus {
    /// User has not yet completed authorization (`authorization_pending`).
    Pending,
    /// Server requested increasing the poll interval (`slow_down`, RFC 8628 §3.5).
    SlowDown {
        /// Suggested additional delay in seconds (RFC 8628 default is +5s).
        extra_secs: u64,
    },
    /// User completed authorization and tokens were issued.
    Authorized(OAuthTokenResponse),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthLoginFlow {
    Browser,
    DeviceCode,
    BrowserPolling,
}

impl OAuthLoginFlow {
    pub fn uses_polling(self) -> bool {
        matches!(self, Self::DeviceCode | Self::BrowserPolling)
    }
}

impl OAuthLoginFlow {
    pub fn for_provider(spec: &ProviderSpec) -> Option<Self> {
        let oauth = spec.oauth.as_ref()?;
        let valid_endpoint = |raw: Option<&str>| {
            raw.and_then(|url| url::Url::parse(url).ok())
                .is_some_and(|url| url.scheme() == "https" && url.host_str().is_some())
        };
        if crate::tencent_login::supports(spec) {
            return (valid_endpoint(oauth.device_url.as_deref())
                && valid_endpoint(oauth.token_url.as_deref()))
            .then_some(Self::BrowserPolling);
        }
        if spec.id == "mel" {
            return (valid_endpoint(oauth.device_url.as_deref())
                && valid_endpoint(oauth.token_url.as_deref()))
            .then_some(Self::DeviceCode);
        }
        if uses_kilo_device_api(spec) {
            return (valid_endpoint(oauth.device_url.as_deref())
                && valid_endpoint(oauth.token_url.as_deref()))
            .then_some(Self::DeviceCode);
        }
        if oauth
            .client_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
            || !valid_endpoint(oauth.token_url.as_deref())
        {
            return None;
        }
        let device = valid_endpoint(oauth.device_url.as_deref());
        let browser = valid_endpoint(oauth.auth_url.as_deref());
        if device && (spec.auth_kind == AuthKind::OAuthDeviceCode || !browser) {
            Some(Self::DeviceCode)
        } else if browser && spec.auth_kind != AuthKind::OAuthDeviceCode {
            Some(Self::Browser)
        } else {
            None
        }
    }
}

fn uses_kilo_device_api(spec: &ProviderSpec) -> bool {
    matches!(spec.id.as_str(), "kilocode" | "megabrain")
}

fn default_device_expires_in() -> u64 {
    DEFAULT_DEVICE_EXPIRES_IN_SECS
}

fn default_device_interval() -> u64 {
    DEFAULT_DEVICE_INTERVAL_SECS
}

/// Generate a cryptographically random RFC 7636 PKCE `code_verifier` (48 random bytes -> 64 URL-safe chars).
pub fn generate_pkce_verifier() -> String {
    let mut bytes = [0u8; 48];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Compute the RFC 7636 `S256` `code_challenge = BASE64URL-ENCODE(SHA256(ASCII(verifier)))`.
pub fn compute_pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Generate a cryptographically random OAuth `state` CSRF token (24 random bytes -> 32 URL-safe chars).
pub fn generate_oauth_state() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Build the default local loopback redirect URI for a provider's OAuth callback port.
pub fn default_redirect_uri(spec: &ProviderSpec) -> String {
    let oauth = spec.oauth.as_ref();
    let port = oauth
        .and_then(|o| o.callback_port)
        .unwrap_or(DEFAULT_OAUTH_CALLBACK_PORT);
    let path = oauth
        .and_then(|o| o.callback_path.as_deref())
        .unwrap_or("/callback");
    format!("http://127.0.0.1:{port}{path}")
}

/// Construct an RFC 7636 S256 PKCE challenge and complete authorization URL for `spec`.
pub fn build_pkce_authorize_url(
    spec: &ProviderSpec,
    redirect_uri: &str,
) -> UrResult<PkceChallenge> {
    let oauth = require_oauth(spec)?;
    let auth_url_raw = oauth
        .auth_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            UrError::auth(format!(
                "provider '{}' does not define an OAuth authorization URL",
                spec.id
            ))
        })?;

    let redirect = redirect_uri.trim();
    if redirect.is_empty() {
        return Err(UrError::validation("OAuth redirect_uri must not be empty"));
    }

    let verifier = generate_pkce_verifier();
    let challenge = compute_pkce_s256_challenge(&verifier);
    let state = generate_oauth_state();

    let mut url = url::Url::parse(auth_url_raw)?;
    let existing_keys: Vec<String> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
    let is_google_auth = url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("accounts.google.com"));

    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        if let Some(client_id) = oauth
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qp.append_pair("client_id", client_id);
        }
        qp.append_pair("redirect_uri", redirect);
        if !oauth.scopes.is_empty() {
            qp.append_pair("scope", &oauth.scopes.join(" "));
        }
        qp.append_pair("state", &state);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        if matches!(spec.id.as_str(), "codex" | "chatgpt") {
            qp.append_pair("originator", "ultimate_router");
            qp.append_pair("id_token_add_organizations", "true");
            qp.append_pair("codex_cli_simplified_flow", "true");
        }

        if is_google_auth {
            if !existing_keys.iter().any(|k| k == "access_type") {
                qp.append_pair("access_type", "offline");
            }
            if !existing_keys.iter().any(|k| k == "prompt") {
                qp.append_pair("prompt", "consent");
            }
        }
    }

    Ok(PkceChallenge {
        verifier,
        challenge,
        state,
        authorize_url: url.to_string(),
    })
}

/// Exchange an OAuth 2.0 authorization code and PKCE `code_verifier` for tokens.
pub async fn exchange_oauth_code(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> UrResult<OAuthTokenResponse> {
    let oauth = require_oauth(spec)?;
    let token_url = require_token_url(spec, oauth)?;

    let code = code.trim();
    let verifier = verifier.trim();
    let redirect_uri = redirect_uri.trim();

    if code.is_empty() {
        return Err(UrError::validation("OAuth authorization code is empty"));
    }
    if verifier.is_empty() {
        return Err(UrError::validation("PKCE code_verifier is empty"));
    }
    if redirect_uri.is_empty() {
        return Err(UrError::validation("OAuth redirect_uri is empty"));
    }

    let mut params: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    if let Some(client_id) = oauth
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(("client_id", client_id));
    }

    let resp = send_oauth_token_request(client, token_url, &params).await?;
    parse_token_response(resp, None).await
}

/// Refresh an OAuth 2.0 access token using a stored `refresh_token`.
///
/// If the upstream provider does not rotate the refresh token, the supplied
/// `refresh_token` is preserved on the returned `OAuthTokenResponse`.
pub async fn refresh_oauth_token(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    refresh_token: &str,
) -> UrResult<OAuthTokenResponse> {
    let oauth = require_oauth(spec)?;
    let token_url = require_token_url(spec, oauth)?;

    let refresh_token = refresh_token.trim();
    if refresh_token.is_empty() {
        return Err(UrError::validation("OAuth refresh_token is empty"));
    }
    if spec.id == "workbuddy" {
        return crate::tencent_login::refresh_workbuddy(client, spec, refresh_token).await;
    }

    let mut params: Vec<(&str, &str)> = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    if let Some(client_id) = oauth
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(("client_id", client_id));
    }

    let resp = send_oauth_token_request(client, token_url, &params).await?;
    parse_token_response(resp, Some(refresh_token)).await
}

/// Initiate an RFC 8628 OAuth 2.0 Device Authorization Grant flow
/// (used by GitHub Copilot, Kiro, Amazon Q, Kimi Coding, MiniMax Code, etc.).
pub async fn start_device_code_flow(
    client: &reqwest::Client,
    spec: &ProviderSpec,
) -> UrResult<DeviceCodeResponse> {
    if crate::tencent_login::supports(spec) {
        return crate::tencent_login::start(client, spec).await;
    }
    let oauth = require_oauth(spec)?;
    let device_url = oauth
        .device_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            UrError::auth(format!(
                "provider '{}' does not define an OAuth device_url",
                spec.id
            ))
        })?;

    if spec.id == "mel" {
        let data = mel_post(client, device_url, serde_json::json!({})).await?;
        let field = |name: &str| {
            data[name]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| UrError::auth(format!("Mel did not return {name}")))
        };
        let url = field("activate_url")?;
        if !url::Url::parse(&url).is_ok_and(|u| {
            u.scheme() == "https" && matches!(u.host_str(), Some("openmel.dev" | "www.openmel.dev"))
        }) {
            return Err(UrError::auth("Invalid Mel approval URL"));
        }
        return Ok(DeviceCodeResponse {
            device_code: field("device_token")?,
            user_code: field("user_code")?,
            verification_uri: url,
            verification_uri_complete: None,
            expires_in: data["expires_in"].as_u64().unwrap_or(600).clamp(1, 1800),
            interval: data["interval"].as_u64().unwrap_or(2).clamp(1, 60),
        });
    }
    if uses_kilo_device_api(spec) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Challenge {
            code: String,
            verification_url: String,
            expires_in: Option<u64>,
        }
        let response = client
            .post(device_url)
            .header("Content-Type", "application/json")
            .send()
            .await
            .map_err(|e| {
                UrError::auth(format!("Device authorization failed: {}", e.without_url()))
            })?;
        if !response.status().is_success() {
            return Err(UrError::auth(format!(
                "{} device authorization failed (HTTP {})",
                spec.name,
                response.status()
            )));
        }
        let data: Challenge = response
            .json()
            .await
            .map_err(|_| UrError::auth("Invalid device authorization response"))?;
        if data.code.trim().is_empty()
            || !url::Url::parse(&data.verification_url)
                .is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some())
        {
            return Err(UrError::auth("Invalid device code or sign-in URL"));
        }
        return Ok(DeviceCodeResponse {
            device_code: data.code.clone(),
            user_code: data.code,
            verification_uri: data.verification_url.clone(),
            verification_uri_complete: Some(data.verification_url),
            expires_in: data.expires_in.unwrap_or(300).clamp(1, 1800),
            interval: 3,
        });
    }
    let scope_joined = oauth.scopes.join(" ");
    let mut params: Vec<(&str, &str)> = Vec::new();
    if let Some(client_id) = oauth
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(("client_id", client_id));
    }
    if !scope_joined.is_empty() {
        params.push(("scope", &scope_joined));
    }

    let resp = send_oauth_form_or_json(client, device_url, &params, false).await?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| UrError::auth(format!("failed to read device code response: {e}")))?;

    if !status.is_success() {
        return Err(UrError::auth(format!(
            "device authorization request failed (HTTP {}): {}",
            status.as_u16(),
            truncate_body(&body)
        )));
    }

    let parsed = parse_device_code_body(&body)?;
    if parsed.device_code.trim().is_empty() || parsed.user_code.trim().is_empty() {
        return Err(UrError::auth(
            "device authorization response missing device_code or user_code",
        ));
    }
    Ok(parsed)
}

async fn mel_post(
    client: &reqwest::Client,
    endpoint: &str,
    body: serde_json::Value,
) -> UrResult<serde_json::Value> {
    let response = client
        .post(endpoint)
        .json(&body)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| UrError::auth("Could not contact Mel sign-in service"))?;
    match response.status().as_u16() {
        200..=299 => response
            .json()
            .await
            .map_err(|_| UrError::auth("Invalid Mel sign-in response")),
        429 => Err(UrError::auth("Mel sign-in rate limited. Try again later.")),
        410 => Err(UrError::auth("Mel code expired. Start sign-in again.")),
        status => Err(UrError::auth(format!("Mel sign-in failed (HTTP {status})"))),
    }
}

/// Execute a single non-blocking RFC 8628 device token poll request.
pub async fn poll_device_code_once(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    device_code: &str,
) -> UrResult<DeviceCodePollStatus> {
    let oauth = require_oauth(spec)?;
    let token_url = require_token_url(spec, oauth)?;

    let device_code = device_code.trim();
    if device_code.is_empty() {
        return Err(UrError::validation("OAuth device_code is empty"));
    }
    if crate::tencent_login::supports(spec) {
        return crate::tencent_login::poll(client, spec, device_code).await;
    }

    if spec.id == "mel" {
        let data = mel_post(
            client,
            token_url,
            serde_json::json!({"device_token":device_code}),
        )
        .await?;
        match data["status"].as_str() {
            Some("pending") => return Ok(DeviceCodePollStatus::Pending),
            Some("denied" | "cancelled" | "rejected") => {
                return Err(UrError::auth("Mel sign-in denied"));
            }
            Some("expired") => return Err(UrError::auth("Mel code expired. Start sign-in again.")),
            _ => (),
        }
        let token = data
            .get("token")
            .or_else(|| data.get("access_token"))
            .ok_or_else(|| UrError::auth("Mel approval did not return a session token"))?;
        return build_token_from_payload(&serde_json::json!({"access_token":token}), None)
            .map(DeviceCodePollStatus::Authorized);
    }
    if uses_kilo_device_api(spec) {
        let mut url = url::Url::parse(token_url)?;
        url.path_segments_mut()
            .map_err(|_| UrError::auth("Invalid device poll URL"))?
            .pop_if_empty()
            .push(device_code);
        let response = client
            .get(url)
            .send()
            .await
            .map_err(|e| UrError::auth(format!("Device poll failed: {}", e.without_url())))?;
        match response.status().as_u16() {
            202 => return Ok(DeviceCodePollStatus::Pending),
            403 => return Err(UrError::auth("Device authorization denied")),
            410 => return Err(UrError::auth("Device code expired")),
            429 => return Ok(DeviceCodePollStatus::SlowDown { extra_secs: 5 }),
            200 => (),
            status => return Err(UrError::auth(format!("Device poll failed (HTTP {status})"))),
        }
        let data: serde_json::Value = response
            .json()
            .await
            .map_err(|_| UrError::auth("Invalid device approval response"))?;
        return match data["status"].as_str() {
            Some("approved") => {
                build_token_from_payload(&serde_json::json!({"access_token":data["token"]}), None)
                    .map(DeviceCodePollStatus::Authorized)
            }
            Some("pending") => Ok(DeviceCodePollStatus::Pending),
            _ => Err(UrError::auth("Unexpected device approval status")),
        };
    }
    let mut params: Vec<(&str, &str)> = vec![
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", device_code),
    ];
    if let Some(client_id) = oauth
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        params.push(("client_id", client_id));
    }

    let resp = send_oauth_token_request(client, token_url, &params).await?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| UrError::auth(format!("failed to read device poll response: {e}")))?;

    let payload = decode_oauth_payload(&body)?;

    if let Some(error_code) = payload.get("error").and_then(|v| v.as_str()) {
        let desc = payload
            .get("error_description")
            .and_then(|v| v.as_str())
            .unwrap_or(error_code);
        return match error_code {
            "authorization_pending" => Ok(DeviceCodePollStatus::Pending),
            "slow_down" => {
                let extra = payload
                    .get("interval")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5);
                Ok(DeviceCodePollStatus::SlowDown { extra_secs: extra })
            }
            "expired_token" => Err(UrError::auth(format!("device code expired: {desc}"))),
            "access_denied" => Err(UrError::auth(format!(
                "device authorization denied by user: {desc}"
            ))),
            other => Err(UrError::auth(format!(
                "device token error '{other}': {desc}"
            ))),
        };
    }

    if !status.is_success() {
        return Err(UrError::auth(format!(
            "device token poll failed (HTTP {}): {}",
            status.as_u16(),
            truncate_body(&body)
        )));
    }

    let token = build_token_from_payload(&payload, None)?;
    Ok(DeviceCodePollStatus::Authorized(token))
}

/// Poll the provider's RFC 8628 token endpoint until authorization succeeds, fails, or expires.
///
/// Honors `device.interval`, RFC 8628 `slow_down` backoff (+5s minimum), and `device.expires_in`.
pub async fn poll_device_code_token(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    device: &DeviceCodeResponse,
) -> UrResult<OAuthTokenResponse> {
    let deadline = Instant::now() + Duration::from_secs(device.expires_in.max(1));
    let mut interval_secs = device.interval.max(1);

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(Duration::from_secs(interval_secs).min(remaining)).await;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(UrError::auth(format!(
                "device code authorization timed out after {}s for provider '{}'",
                device.expires_in, spec.id
            )));
        }

        let result = tokio::time::timeout(
            remaining,
            poll_device_code_once(client, spec, &device.device_code),
        )
        .await
        .map_err(|_| UrError::auth("device code authorization expired"))??;
        match result {
            DeviceCodePollStatus::Authorized(token) => return Ok(token),
            DeviceCodePollStatus::Pending => {}
            DeviceCodePollStatus::SlowDown { extra_secs } => {
                interval_secs = interval_secs.saturating_add(extra_secs.max(5));
            }
        }
    }
}

/// Returns `true` if `expires_at` is present and within `margin_secs` seconds of now (or already past).
///
/// Returns `false` if `expires_at` is `None` (token has no known expiration timestamp).
pub fn is_token_expiring_soon(expires_at: Option<DateTime<Utc>>, margin_secs: i64) -> bool {
    let Some(exp) = expires_at else {
        return false;
    };
    let threshold = Utc::now() + chrono::Duration::seconds(margin_secs);
    exp <= threshold
}

// Routing hint only, never an authentication or authorization decision.
pub(crate) fn codex_account_hint(jwt: &str) -> Option<String> {
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?).ok()?;
    let id = claims["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .or_else(|| claims["chatgpt_account_id"].as_str())?;
    (!id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| id.to_owned())
}

/// Write an `OAuthTokenResponse` into a `ProviderAccountConfig`.
pub fn apply_token_to_account(account: &mut ProviderAccountConfig, token: &OAuthTokenResponse) {
    if matches!(account.provider_id.as_str(), "codex" | "chatgpt") {
        let hint = codex_account_hint(&token.access_token)
            .or_else(|| token.id_token.as_deref().and_then(codex_account_hint));
        if hint.is_some() || token.id_token.is_some() {
            account
                .extra_headers
                .retain(|k, _| !k.eq_ignore_ascii_case("ChatGPT-Account-Id"));
            if let Some(id) = hint {
                account
                    .extra_headers
                    .insert("ChatGPT-Account-Id".into(), id);
            }
        }
    }
    account.oauth_access_token = Some(token.access_token.clone());
    if let Some(refresh) = &token.refresh_token {
        account.oauth_refresh_token = Some(refresh.clone());
    }
    if let Some(exp) = token.expires_at {
        account.oauth_expires_at = Some(exp);
    } else if let Some(secs) = token.expires_in {
        account.oauth_expires_at = Some(Utc::now() + chrono::Duration::seconds(secs));
    }
}

// ── Internal helpers ───────────────────────────────────────────────────────────

fn require_oauth(spec: &ProviderSpec) -> UrResult<&OAuthMetadata> {
    spec.oauth.as_ref().ok_or_else(|| {
        UrError::auth(format!(
            "provider '{}' does not support OAuth authentication",
            spec.id
        ))
    })
}

fn require_token_url<'a>(spec: &ProviderSpec, oauth: &'a OAuthMetadata) -> UrResult<&'a str> {
    oauth
        .token_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            UrError::auth(format!(
                "provider '{}' does not define an OAuth token_url",
                spec.id
            ))
        })
}

fn prefers_json_token_body(token_url: &str) -> bool {
    url::Url::parse(token_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .is_some_and(|host| {
            host == "api.anthropic.com"
                || host.ends_with(".anthropic.com")
                || host.ends_with(".auth.desktop.kiro.dev")
        })
}

async fn send_oauth_token_request(
    client: &reqwest::Client,
    url: &str,
    params: &[(&str, &str)],
) -> UrResult<reqwest::Response> {
    send_oauth_form_or_json(client, url, params, prefers_json_token_body(url)).await
}

async fn send_oauth_form_or_json(
    client: &reqwest::Client,
    url: &str,
    params: &[(&str, &str)],
    use_json: bool,
) -> UrResult<reqwest::Response> {
    let req = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json");

    let req = if use_json {
        let mut map = serde_json::Map::with_capacity(params.len());
        for (k, v) in params {
            map.insert(
                (*k).to_string(),
                serde_json::Value::String((*v).to_string()),
            );
        }
        req.json(&serde_json::Value::Object(map))
    } else {
        req.form(params)
    };

    req.send()
        .await
        .map_err(|e| UrError::auth(format!("OAuth HTTP request failed: {}", e.without_url())))
}

async fn parse_token_response(
    resp: reqwest::Response,
    fallback_refresh_token: Option<&str>,
) -> UrResult<OAuthTokenResponse> {
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| UrError::auth(format!("failed to read OAuth token response: {e}")))?;

    let payload = decode_oauth_payload(&body)?;

    if let Some(error_code) = payload.get("error").and_then(|v| v.as_str()) {
        let desc = payload
            .get("error_description")
            .and_then(|v| v.as_str())
            .unwrap_or(error_code);
        return Err(UrError::auth(format!("OAuth error '{error_code}': {desc}")));
    }

    if !status.is_success() {
        return Err(UrError::auth(format!(
            "OAuth token exchange failed (HTTP {}): {}",
            status.as_u16(),
            truncate_body(&body)
        )));
    }

    build_token_from_payload(&payload, fallback_refresh_token)
}

/// Parse an OAuth response body that may be JSON or `application/x-www-form-urlencoded`.
fn decode_oauth_payload(body: &str) -> UrResult<serde_json::Value> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(UrError::auth("empty OAuth response body"));
    }

    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed)
        && json.is_object()
    {
        return Ok(json);
    }

    // Fallback for providers like GitHub if form-urlencoded is returned.
    let pairs: HashMap<String, String> = url::form_urlencoded::parse(trimmed.as_bytes())
        .into_owned()
        .collect();
    if pairs.is_empty() {
        return Err(UrError::auth(format!(
            "unrecognized OAuth response payload: {}",
            truncate_body(trimmed)
        )));
    }

    let mut map = serde_json::Map::with_capacity(pairs.len());
    for (k, v) in pairs {
        if (k == "expires_in" || k == "interval")
            && let Ok(num) = v.parse::<i64>()
        {
            map.insert(k, serde_json::Value::Number(num.into()));
            continue;
        }
        map.insert(k, serde_json::Value::String(v));
    }
    Ok(serde_json::Value::Object(map))
}

fn parse_device_code_body(body: &str) -> UrResult<DeviceCodeResponse> {
    let payload = decode_oauth_payload(body)?;
    if let Some(error_code) = payload.get("error").and_then(|v| v.as_str()) {
        let desc = payload
            .get("error_description")
            .and_then(|v| v.as_str())
            .unwrap_or(error_code);
        return Err(UrError::auth(format!(
            "device authorization error '{error_code}': {desc}"
        )));
    }
    serde_json::from_value(payload)
        .map_err(|e| UrError::auth(format!("invalid device code response JSON: {e}")))
}

fn build_token_from_payload(
    payload: &serde_json::Value,
    fallback_refresh_token: Option<&str>,
) -> UrResult<OAuthTokenResponse> {
    let access_token = payload
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| UrError::auth("OAuth token response missing access_token"))?
        .to_string();

    let refresh_token = payload
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| fallback_refresh_token.map(ToString::to_string));

    let token_type = payload
        .get("token_type")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let expires_in = payload.get("expires_in").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    });

    let expires_at = payload
        .get("expires_at")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|| expires_in.map(|secs| Utc::now() + chrono::Duration::seconds(secs)));

    let scope = payload
        .get("scope")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let id_token = payload
        .get("id_token")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    Ok(OAuthTokenResponse {
        access_token,
        refresh_token,
        token_type,
        expires_in,
        expires_at,
        scope,
        id_token,
    })
}

fn truncate_body(body: &str) -> String {
    let trimmed = body.trim();
    const MAX_LEN: usize = 300;
    if trimmed.chars().count() <= MAX_LEN {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(MAX_LEN).collect();
        s.push_str("...");
        s
    }
}
