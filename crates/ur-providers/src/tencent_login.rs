//! WorkBuddy and CodeBuddy use a browser session and polling, not RFC 8628.

use serde::Deserialize;
use ur_core::{UrError, UrResult};

use crate::{DeviceCodePollStatus, DeviceCodeResponse, OAuthTokenResponse, ProviderSpec};

pub(crate) fn supports(spec: &ProviderSpec) -> bool {
    matches!(
        spec.id.as_str(),
        "workbuddy" | "codebuddy-cn" | "codebuddy-intl"
    )
}

#[derive(Deserialize)]
struct Envelope<T> {
    code: i64,
    data: Option<T>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LoginState {
    Text(String),
    Number(u64),
}

#[derive(Deserialize)]
struct Session {
    state: LoginState,
    #[serde(rename = "authUrl", alias = "url")]
    auth_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<i64>,
}

fn endpoint(spec: &ProviderSpec, start: bool) -> UrResult<url::Url> {
    spec.oauth
        .as_ref()
        .and_then(|oauth| {
            if start {
                oauth.device_url.as_deref()
            } else {
                oauth.token_url.as_deref()
            }
        })
        .ok_or_else(|| UrError::auth("No browser sign-in endpoint configured"))?
        .parse()
        .map_err(Into::into)
}

fn request(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    method: reqwest::Method,
    url: url::Url,
    poll: bool,
) -> reqwest::RequestBuilder {
    let domain = url.host_str().unwrap_or_default().to_string();
    let mut req = client
        .request(method, url)
        .header("Accept", "application/json")
        .header("X-Product", "SaaS");
    if spec.id != "workbuddy" {
        req = req
            .header("X-Requested-With", "XMLHttpRequest")
            .header("X-Domain", domain)
            .header("X-No-Authorization", "true")
            .header("X-No-User-Id", "true");
        if let Some(agent) = spec.extra_headers.get("user-agent") {
            req = req.header(reqwest::header::USER_AGENT, agent);
        }
        if poll {
            req = req
                .header("X-No-Enterprise-Id", "true")
                .header("X-No-Department-Info", "true");
        }
    }
    req
}

async fn response<T: serde::de::DeserializeOwned>(
    req: reqwest::RequestBuilder,
) -> UrResult<Envelope<T>> {
    let resp = req
        .send()
        .await
        .map_err(|e| UrError::auth(e.without_url().to_string()))?;
    if !resp.status().is_success() {
        return Err(UrError::auth(format!(
            "Browser sign-in failed (HTTP {})",
            resp.status().as_u16()
        )));
    }
    resp.json()
        .await
        .map_err(|_| UrError::auth("Invalid browser sign-in response"))
}

pub(crate) async fn start(
    client: &reqwest::Client,
    spec: &ProviderSpec,
) -> UrResult<DeviceCodeResponse> {
    let mut url = endpoint(spec, true)?;
    if !url.query_pairs().any(|(key, _)| key == "platform") {
        url.query_pairs_mut().append_pair("platform", "CLI");
    }
    let payload = if spec.id == "workbuddy" {
        serde_json::json!({"platform": "CLI"})
    } else {
        serde_json::json!({})
    };
    let envelope = response::<Session>(
        request(client, spec, reqwest::Method::POST, url, false).json(&payload),
    )
    .await?;
    let session = envelope
        .data
        .filter(|_| envelope.code == 0)
        .ok_or_else(|| {
            UrError::auth(format!(
                "Browser sign-in could not start (provider code {})",
                envelope.code
            ))
        })?;
    let state = match session.state {
        LoginState::Text(value) => value,
        LoginState::Number(value) => value.to_string(),
    };
    if state.trim().is_empty()
        || !url::Url::parse(&session.auth_url).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        })
    {
        return Err(UrError::auth(
            "Provider did not return a valid sign-in link",
        ));
    }
    Ok(DeviceCodeResponse {
        device_code: state,
        user_code: String::new(), // The state is private; there is nothing for the user to type.
        verification_uri: session.auth_url,
        verification_uri_complete: None,
        expires_in: 600,
        interval: 5,
    })
}

pub(crate) async fn poll(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    state: &str,
) -> UrResult<DeviceCodePollStatus> {
    let mut url = endpoint(spec, false)?;
    url.query_pairs_mut().append_pair("state", state);
    // Pending responses can carry a different data shape than completed responses.
    let envelope =
        response::<serde_json::Value>(request(client, spec, reqwest::Method::GET, url, true))
            .await?;
    if envelope.code == 11217 {
        return Ok(DeviceCodePollStatus::Pending);
    }
    Ok(DeviceCodePollStatus::Authorized(parse_tokens(
        spec, envelope, None,
    )?))
}

pub(crate) async fn refresh_workbuddy(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    refresh: &str,
) -> UrResult<OAuthTokenResponse> {
    let mut url = endpoint(spec, false)?;
    let path = format!("{}/refresh", url.path().trim_end_matches('/'));
    url.set_path(&path);
    let req = request(client, spec, reqwest::Method::POST, url, false)
        .header("X-Refresh-Token", refresh)
        .json(&serde_json::json!({}));
    parse_tokens(spec, response(req).await?, Some(refresh))
}

fn parse_tokens(
    spec: &ProviderSpec,
    envelope: Envelope<serde_json::Value>,
    refresh: Option<&str>,
) -> UrResult<OAuthTokenResponse> {
    let tokens = envelope
        .data
        .filter(|_| envelope.code == 0)
        .and_then(|data| serde_json::from_value::<Tokens>(data).ok())
        .filter(|tokens| !tokens.access_token.trim().is_empty())
        .ok_or_else(|| {
            UrError::auth(format!(
                "Provider did not issue a token (code {})",
                envelope.code
            ))
        })?;
    Ok(OAuthTokenResponse {
        access_token: tokens.access_token,
        refresh_token: tokens
            .refresh_token
            .filter(|s| !s.trim().is_empty())
            .or_else(|| refresh.map(str::to_owned)),
        token_type: tokens.token_type.or_else(|| Some("Bearer".into())),
        expires_in: tokens
            .expires_in
            .filter(|&s| (1..=31_536_000).contains(&s))
            .or(Some(if spec.id == "workbuddy" {
                31_104_000
            } else {
                86_400
            })),
        expires_at: None,
        scope: None,
        id_token: None,
    })
}
