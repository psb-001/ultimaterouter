//! Loopback callback for desktop browser sign-in.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::{Router, extract::Query, http::StatusCode, routing::get};
use parking_lot::Mutex;
use serde::Deserialize;
use tokio::{net::TcpListener, sync::oneshot};
use ur_core::{UrError, UrResult};
use ur_providers::{
    OAuthTokenResponse, ProviderSpec, build_pkce_authorize_url, exchange_oauth_code,
};

#[derive(Deserialize)]
struct Callback {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

pub async fn browser_login(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    redirect: &str,
    open: impl FnOnce(String),
) -> UrResult<OAuthTokenResponse> {
    let mut uri = url::Url::parse(redirect)?;
    let ip = match uri.host() {
        Some(url::Host::Ipv4(ip)) if ip.is_loopback() => IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() => IpAddr::V6(ip),
        Some(url::Host::Domain("localhost")) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        _ => return Err(UrError::auth("Desktop OAuth requires a loopback callback")),
    };
    if uri.scheme() != "http"
        || uri.query().is_some()
        || uri.fragment().is_some()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.path().contains(['{', '}', '*'])
    {
        return Err(UrError::auth("Invalid desktop OAuth callback URL"));
    }
    let addr = SocketAddr::new(ip, uri.port_or_known_default().unwrap_or(80));
    let listener = TcpListener::bind(addr).await.map_err(|err| {
        UrError::auth(format!(
            "Could not start the sign-in callback on port {}: {err}",
            addr.port()
        ))
    })?;
    if addr.port() == 0 {
        let port = listener
            .local_addr()
            .map_err(|err| UrError::auth(err.to_string()))?
            .port();
        uri.set_port(Some(port))
            .map_err(|_| UrError::auth("Invalid OAuth callback port"))?;
    }

    let challenge = build_pkce_authorize_url(spec, uri.as_str())?;
    let expected_state = Arc::new(challenge.state);
    let (sender, receiver) = oneshot::channel();
    let sender = Arc::new(Mutex::new(Some(sender)));
    let router = Router::new().route(
        uri.path(),
        get(move |Query(query): Query<Callback>| {
            let sender = sender.clone();
            let expected_state = expected_state.clone();
            async move {
                if query.state.as_deref() != Some(expected_state.as_str()) {
                    return (
                        StatusCode::BAD_REQUEST,
                        "This sign-in link does not match the current attempt.",
                    );
                }
                let (result, status, message) = match (query.error.as_deref(), query.code) {
                    (Some("access_denied"), _) => (
                        Err(UrError::auth("Sign-in was declined")),
                        StatusCode::BAD_REQUEST,
                        "Sign-in was declined. Return to Ultimate Router.",
                    ),
                    (Some(_), _) => (
                        Err(UrError::auth(
                            "The provider rejected the authorization request",
                        )),
                        StatusCode::BAD_REQUEST,
                        "The provider rejected sign-in. Return to Ultimate Router.",
                    ),
                    (None, Some(code)) if !code.trim().is_empty() => (
                        Ok(code),
                        StatusCode::OK,
                        "Authorization received. Return to Ultimate Router to finish connecting.",
                    ),
                    _ => {
                        return (
                            StatusCode::BAD_REQUEST,
                            "The sign-in callback was missing its authorization code.",
                        );
                    }
                };
                if let Some(sender) = sender.lock().take() {
                    let _ = sender.send(result);
                }
                (status, message)
            }
        }),
    );

    let (stop, stopped) = oneshot::channel();
    let serve = async {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    };
    tokio::pin!(serve);
    open(challenge.authorize_url);
    let callback = tokio::select! {
        ended = &mut serve => return Err(UrError::auth(format!("The sign-in callback stopped: {:?}", ended.err()))),
        result = tokio::time::timeout(Duration::from_secs(300), receiver) => {
            result.map_err(|_| UrError::auth("Sign-in timed out. Start a new sign-in to try again."))?
                .map_err(|_| UrError::auth("The sign-in callback closed unexpectedly"))?
        }
    };
    let _ = stop.send(());
    let _ = tokio::time::timeout(Duration::from_secs(1), &mut serve).await;
    exchange_oauth_code(client, spec, &callback?, &challenge.verifier, uri.as_str()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Form, Json, routing::post};
    use std::collections::HashMap;
    use ur_providers::ProviderRegistry;

    #[tokio::test]
    async fn browser_callback_requires_matching_state_then_exchanges_code() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", upstream.local_addr().unwrap());
        let server = tokio::spawn(async {
            axum::serve(upstream, Router::new().route("/token", post(
                |Form(fields): Form<HashMap<String, String>>| async move {
                    assert_eq!(fields["code"], "mock-code");
                    assert_eq!(fields["grant_type"], "authorization_code");
                    Json(serde_json::json!({
                        "access_token": "mock-token",
                        "scope": ur_providers::compute_pkce_s256_challenge(&fields["code_verifier"]),
                        "token_type": "Bearer",
                    }))
                },
            ))).await.unwrap();
        });
        let mut spec = ProviderRegistry::global().get("codex").unwrap().clone();
        let metadata = spec.oauth.as_mut().unwrap();
        metadata.auth_url = Some(format!("{base}/authorize"));
        metadata.token_url = Some(format!("{base}/token"));
        let client = reqwest::Client::new();
        let (send_url, receive_url) = oneshot::channel();
        let login = browser_login(&client, &spec, "http://127.0.0.1:0/auth/callback", |url| {
            send_url.send(url).unwrap();
        });
        let browser = async {
            let url = url::Url::parse(&receive_url.await.unwrap()).unwrap();
            let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
            let callback = &params["redirect_uri"];
            assert_eq!(url::Url::parse(callback).unwrap().path(), "/auth/callback");
            let bad = client
                .get(callback)
                .query(&[("state", "stale"), ("code", "wrong")])
                .send()
                .await
                .unwrap();
            assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
            let good = client
                .get(callback)
                .query(&[("state", params["state"].as_str()), ("code", "mock-code")])
                .send()
                .await
                .unwrap();
            assert_eq!(good.status(), StatusCode::OK);
            params["code_challenge"].clone()
        };
        let (token, expected_challenge) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(login, browser)
        })
        .await
        .expect("local sign-in completed");
        let token = token.unwrap();
        assert_eq!(token.access_token, "mock-token");
        assert_eq!(token.scope.as_deref(), Some(expected_challenge.as_str()));
        server.abort();
    }
}
