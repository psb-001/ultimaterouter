use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{Duration, Utc};
use indexmap::IndexMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use ur_core::{AuthKind, Capability, ProviderAccountConfig, ProviderCategory, UrError, WireFormat};

use crate::{
    DeviceCodePollStatus, DiscoverySource, DynamicProviderRegistry, LocalCredentialDiscovery,
    OAuthMetadata, ProviderRegistry, ProviderSpec, apply_token_to_account,
    build_pkce_authorize_url, compute_pkce_s256_challenge, default_redirect_uri,
    exchange_oauth_code, infer_custom_provider_spec, is_token_expiring_soon, poll_device_code_once,
    poll_device_code_token, refresh_oauth_token, resolve_upstream_request, start_device_code_flow,
    test_provider_connection,
};

// ── Helper: minimal in-process HTTP server for real reqwest tests ──────────────

async fn spawn_mock_http_server<F>(handler: F) -> String
where
    F: Fn(usize, String) -> (u16, &'static str, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr");
    let handler = Arc::new(handler);
    let counter = Arc::new(AtomicUsize::new(0));

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            let call_idx = counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16384];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]).into_owned();
                let (status, content_type, body) = handler(call_idx, req_str);
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    format!("http://{addr}")
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

// ── 1. Catalog Deserialization & Lookup Tests ──────────────────────────────────

#[test]
fn global_catalog_deserializes_all_574_providers_and_thousands_of_models() {
    let reg = ProviderRegistry::global();
    assert_eq!(reg.len(), 575);
    assert_eq!(reg.all().len(), 575);
    assert!(!reg.is_empty());

    let models = reg.all_models();
    assert!(models.len() >= 5_500);

    let oauths = reg.oauth_providers();
    assert_eq!(oauths.len(), 42);
    assert!(oauths.iter().any(|p| p.id == "mel"));

    // Every provider must have a non-empty canonical ID and name.
    for spec in reg.all() {
        assert!(!spec.id.is_empty(), "provider ID must not be empty");
        assert!(!spec.name.is_empty(), "provider name must not be empty");
        assert!(
            !spec.base_url.is_empty(),
            "provider base_url must not be empty"
        );
    }
}

#[test]
fn lookup_by_canonical_id_and_alias() {
    let reg = ProviderRegistry::global();

    let canonical_ids = [
        "anthropic",
        "openai",
        "gemini",
        "deepseek",
        "openrouter",
        "claude",
        "codex",
        "antigravity",
        "kiro",
        "cursor",
        "ollama-local",
        "groq",
        "cerebras",
        "fireworks",
        "bedrock",
        "vertex",
        "github",
        "glm",
        "kimi",
        "minimax",
    ];
    for id in canonical_ids {
        let spec = reg
            .get(id)
            .unwrap_or_else(|| panic!("expected canonical provider '{id}' to exist"));
        assert_eq!(spec.id, id);
        assert!(spec.matches_id_or_alias(id));
    }

    // Case-insensitive + whitespace-trimmed canonical lookup
    assert_eq!(reg.get("  OpenAI  ").unwrap().id, "openai");
    assert_eq!(reg.get("ANTHROPIC").unwrap().id, "anthropic");

    // Alias lookups
    let alias_expectations = [
        ("google", "gemini"),
        ("ds", "deepseek"),
        ("cc", "claude"),
        ("claude-code", "claude"),
        ("claude-code-api", "claude"),
        ("cx", "codex"),
        ("codex-api", "codex"),
        ("ag", "antigravity"),
        ("kr", "kiro"),
        ("cu", "cursor"),
        ("ollama", "ollama-local"),
        ("br", "bedrock"),
        ("aws-bedrock", "bedrock"),
        ("vx", "vertex"),
        ("gh", "github"),
        ("zai-global-coding", "glm"),
        ("moonshot-global", "kimi"),
        ("minimax-global", "minimax"),
        ("pplx", "perplexity"),
        ("hf", "huggingface"),
        ("lmstudio", "lm-studio"),
    ];
    for (alias, expected_id) in alias_expectations {
        let spec = reg
            .get(alias)
            .unwrap_or_else(|| panic!("expected alias '{alias}' to resolve to '{expected_id}'"));
        assert_eq!(spec.id, expected_id, "alias '{alias}' mapped wrong");
        assert_eq!(reg.resolve_canonical_id(alias), Some(expected_id));
        assert!(spec.matches_id_or_alias(alias));
    }

    assert!(reg.get("").is_none());
    assert!(reg.get("   ").is_none());
    assert!(reg.get("nonexistent-provider-xyz").is_none());
}

#[test]
fn search_relevance_category_counts_and_model_lookup() {
    let reg = ProviderRegistry::global();

    // Exact ID match must rank first
    let openai_results = reg.search("openai", None, None, false);
    assert!(!openai_results.is_empty());
    assert_eq!(openai_results[0].id, "openai");

    // Exact alias match ("ds" -> deepseek) must rank above mere substring matches
    let ds_results = reg.search("ds", None, None, false);
    assert!(!ds_results.is_empty());
    assert_eq!(ds_results[0].id, "deepseek");

    // Model ID search finds providers advertising that model
    let model_search = reg.search("claude-opus-4-8", None, None, false);
    assert!(
        model_search.iter().any(|p| p.id == "anthropic"),
        "expected anthropic when searching for claude-opus-4-8"
    );

    // Category filter + free_only filter + auth_kind filter
    let local_providers = reg.by_category(ProviderCategory::Local);
    assert!(local_providers.iter().any(|p| p.id == "ollama-local"));
    assert!(local_providers.iter().any(|p| p.id == "lm-studio"));

    let free_oauth = reg.search(
        "",
        Some(ProviderCategory::OAuth),
        Some(AuthKind::OAuthPkce),
        true,
    );
    for spec in &free_oauth {
        assert_eq!(spec.category, ProviderCategory::OAuth);
        assert_eq!(spec.auth_kind, AuthKind::OAuthPkce);
        assert!(spec.free_tier);
    }

    // Category counts must sum to exact 574
    let counts = reg.category_counts();
    let total: usize = counts.values().sum();
    assert_eq!(total, 575);
    assert_eq!(
        counts.get(&ProviderCategory::Local).copied(),
        Some(local_providers.len())
    );

    // Exact and leaf model lookup
    let anthropic_providers = reg.find_providers_for_model("claude-opus-4-8");
    assert!(anthropic_providers.iter().any(|p| p.id == "anthropic"));

    let groq_exact = reg.find_providers_for_model("openai/gpt-oss-120b");
    assert!(groq_exact.iter().any(|p| p.id == "groq"));

    let groq_leaf = reg.find_providers_for_model("gpt-oss-120b");
    assert!(groq_leaf.iter().any(|p| p.id == "groq"));

    assert!(reg.find_providers_for_model("   ").is_empty());
}

// ── 2. DynamicProviderRegistry & Custom Compatible Node Tests ──────────────────

#[test]
fn dynamic_registry_custom_openai_and_anthropic_nodes() {
    let dyn_reg = DynamicProviderRegistry::new();
    assert_eq!(dyn_reg.all().len(), 575);

    // Register custom OpenAI Chat compatible node with default Bearer auth
    let node1 = dyn_reg.register_custom_openai_compatible(
        "My vLLM Cluster",
        "https://vllm.internal.corp/v1",
        None,
        vec![
            "qwen3-coder-32b".to_string(),
            "llama-4-maverick".to_string(),
        ],
    );
    assert_eq!(node1.id, "openai-compatible-chat-my-vllm-cluster");
    assert_eq!(node1.category, ProviderCategory::Custom);
    assert_eq!(node1.wire_format, WireFormat::OpenAiChat);
    assert_eq!(node1.auth_kind, AuthKind::Bearer);
    assert_eq!(node1.auth_header.as_deref(), Some("Authorization"));
    assert_eq!(
        node1.models_url.as_deref(),
        Some("https://vllm.internal.corp/v1/models")
    );
    assert!(node1.aliases.contains(&"my-vllm-cluster".to_string()));

    // Register a second node with the same name -> auto-deduplicated suffix -2 + custom header
    let node2 = dyn_reg.register_custom_openai_compatible(
        "My vLLM Cluster",
        "https://vllm2.internal.corp",
        Some("X-Internal-Token".to_string()),
        vec!["deepseek-r2".to_string()],
    );
    assert_eq!(node2.id, "openai-compatible-chat-my-vllm-cluster-2");
    assert_eq!(node2.auth_kind, AuthKind::CustomHeader);
    assert_eq!(node2.auth_header.as_deref(), Some("X-Internal-Token"));

    // Register custom OpenAI Responses compatible node
    let resp_node = dyn_reg.register_custom_openai_responses_compatible(
        "Responses Gateway",
        "https://resp.internal.corp/v1",
        Some("x-api-key".to_string()),
        vec!["o4-internal".to_string()],
    );
    assert_eq!(
        resp_node.id,
        "openai-compatible-responses-responses-gateway"
    );
    assert_eq!(resp_node.wire_format, WireFormat::OpenAiResponses);
    assert_eq!(resp_node.auth_kind, AuthKind::XApiKey);

    // Register custom Anthropic compatible node
    let anth_node = dyn_reg.register_custom_anthropic_compatible(
        "Enterprise Claude Proxy",
        "https://claude-gw.internal.corp",
        vec!["claude-enterprise-4".to_string()],
    );
    assert_eq!(anth_node.id, "anthropic-compatible-enterprise-claude-proxy");
    assert_eq!(anth_node.wire_format, WireFormat::AnthropicMessages);
    assert_eq!(anth_node.auth_kind, AuthKind::XApiKey);
    assert_eq!(anth_node.auth_header.as_deref(), Some("x-api-key"));
    assert_eq!(
        anth_node
            .extra_headers
            .get("anthropic-version")
            .map(String::as_str),
        Some("2023-06-01")
    );
    assert_eq!(
        anth_node.models_url.as_deref(),
        Some("https://claude-gw.internal.corp/v1/models")
    );

    // Lookup by canonical ID and alias
    assert_eq!(
        dyn_reg
            .get("openai-compatible-chat-my-vllm-cluster")
            .unwrap()
            .name,
        "My vLLM Cluster"
    );
    assert_eq!(
        dyn_reg.get("my-vllm-cluster").unwrap().id,
        "openai-compatible-chat-my-vllm-cluster"
    );
    assert_eq!(
        dyn_reg.get("anthropic").unwrap().id,
        "anthropic",
        "built-in providers must remain accessible"
    );

    // Query APIs include custom nodes
    assert_eq!(dyn_reg.all().len(), 575 + 4);
    assert_eq!(dyn_reg.by_category(ProviderCategory::Custom).len(), 4);
    assert_eq!(
        dyn_reg
            .category_counts()
            .get(&ProviderCategory::Custom)
            .copied(),
        Some(4)
    );

    let model_hits = dyn_reg.find_providers_for_model("claude-enterprise-4");
    assert_eq!(model_hits.len(), 1);
    assert_eq!(
        model_hits[0].id,
        "anthropic-compatible-enterprise-claude-proxy"
    );

    let search_hits = dyn_reg.search(
        "Enterprise Claude",
        Some(ProviderCategory::Custom),
        None,
        false,
    );
    assert_eq!(search_hits.len(), 1);
    assert_eq!(search_hits[0].id, anth_node.id);

    // Unregister custom node
    let removed = dyn_reg.unregister_custom(&node2.id);
    assert!(removed.is_some());
    assert!(dyn_reg.get(&node2.id).is_none());
    assert_eq!(dyn_reg.custom_providers().len(), 3);

    // Infer synthetic specs for standard custom ID prefixes
    let inferred = infer_custom_provider_spec(
        "anthropic-compatible-team-b",
        "https://team-b.local",
        None,
        vec!["claude-sonnet-4".to_string()],
    )
    .expect("should infer anthropic-compatible spec");
    assert_eq!(inferred.wire_format, WireFormat::AnthropicMessages);
    assert!(
        infer_custom_provider_spec("unknown-prefix", "https://x.local", None, vec![]).is_none()
    );
}

// ── 3. RFC 7636 PKCE S256 & OAuth / Device Code Flow Tests ─────────────────────

#[test]
fn pkce_s256_matches_rfc_7636_appendix_b_vector() {
    // Official RFC 7636 Appendix B test vector:
    // verifier  = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
    // challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    assert_eq!(compute_pkce_s256_challenge(verifier), expected);
}

#[test]
fn build_pkce_authorize_url_for_claude_codex_github_and_antigravity() {
    let reg = ProviderRegistry::global();

    for provider_id in ["claude", "codex", "chatgpt", "github", "antigravity"] {
        let spec = reg.get(provider_id).unwrap();
        let redirect = default_redirect_uri(spec);
        let pkce = build_pkce_authorize_url(spec, &redirect)
            .unwrap_or_else(|e| panic!("PKCE build failed for {provider_id}: {e}"));

        // RFC 7636 §4.1: verifier length in [43, 128], URL-safe unpadded characters
        assert!(
            (43..=128).contains(&pkce.verifier.len()),
            "verifier length out of range for {provider_id}"
        );
        assert!(
            pkce.verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
        );
        assert_eq!(
            compute_pkce_s256_challenge(&pkce.verifier),
            pkce.challenge,
            "challenge must equal BASE64URL(SHA256(verifier))"
        );
        assert!(!pkce.state.is_empty());

        let parsed = url::Url::parse(&pkce.authorize_url).expect("valid authorize URL");
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();

        assert_eq!(
            params.get("response_type").map(String::as_str),
            Some("code")
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            params.get("code_challenge").map(String::as_str),
            Some(pkce.challenge.as_str())
        );
        assert_eq!(
            params.get("state").map(String::as_str),
            Some(pkce.state.as_str())
        );
        assert_eq!(
            params.get("redirect_uri").map(String::as_str),
            Some(redirect.as_str())
        );

        let expected_cid = spec.oauth.as_ref().unwrap().client_id.as_deref();
        assert_eq!(params.get("client_id").map(String::as_str), expected_cid);

        let expected_scope = spec.oauth.as_ref().unwrap().scopes.join(" ");
        assert_eq!(
            params.get("scope").map(String::as_str),
            Some(expected_scope.as_str())
        );

        if matches!(provider_id, "codex" | "chatgpt") {
            assert_eq!(redirect, "http://127.0.0.1:1455/auth/callback");
            assert_eq!(params["originator"], "ultimate_router");
            assert_eq!(
                params["client_id"],
                reg.get("codex")
                    .unwrap()
                    .oauth
                    .as_ref()
                    .unwrap()
                    .client_id
                    .as_deref()
                    .unwrap()
            );
            assert_eq!(params["codex_cli_simplified_flow"], "true");
        }
        if provider_id == "antigravity" {
            assert_eq!(
                params.get("access_type").map(String::as_str),
                Some("offline")
            );
            assert_eq!(params.get("prompt").map(String::as_str), Some("consent"));
        }
    }

    // Non-OAuth provider must fail cleanly
    let openai = reg.get("openai").unwrap();
    assert!(matches!(
        build_pkce_authorize_url(openai, "http://127.0.0.1:8085/callback"),
        Err(UrError::Auth(_))
    ));

    // Empty redirect_uri must fail with Validation error
    let claude = reg.get("claude").unwrap();
    assert!(matches!(
        build_pkce_authorize_url(claude, "   "),
        Err(UrError::Validation(_))
    ));
}

#[tokio::test]
async fn mel_device_login_keeps_device_token_out_of_browser() {
    let mut spec = ProviderRegistry::global().get("mel").unwrap().clone();
    assert_eq!(
        crate::OAuthLoginFlow::for_provider(&spec),
        Some(crate::OAuthLoginFlow::DeviceCode)
    );
    let base = spawn_mock_http_server(|n, req| {
        let reply = if n == 0 {
            assert!(req.starts_with("POST /start "));
            r#"{"activate_url":"https://openmel.dev/activate","user_code":"TEST","device_token":"private-fixture","expires_in":600,"interval":2}"#
        } else {
            assert!(req.starts_with("POST /poll ") && req.contains(r#""device_token":"private-fixture""#));
            match n {
                1 => r#"{"status":"pending"}"#,
                2 => r#"{"status":"approved","token":"session-fixture"}"#,
                _ => r#"{"status":"expired"}"#,
            }
        };
        (200,"application/json",reply.into())
    }).await;
    let oauth = spec.oauth.as_mut().unwrap();
    oauth.device_url = Some(format!("{base}/start"));
    oauth.token_url = Some(format!("{base}/poll"));
    let client = reqwest::Client::new();
    let d = start_device_code_flow(&client, &spec).await.unwrap();
    assert_eq!(d.user_code, "TEST");
    assert!(!d.verification_uri.contains(&d.device_code));
    let poll = || poll_device_code_once(&client, &spec, &d.device_code);
    assert_eq!(poll().await.unwrap(), DeviceCodePollStatus::Pending);
    assert!(
        matches!(poll().await.unwrap(),DeviceCodePollStatus::Authorized(t) if t.access_token == "session-fixture")
    );
    assert!(poll().await.is_err());
}

#[tokio::test]
async fn kilo_device_approval_and_terminal_states() {
    for id in ["kilocode", "megabrain"] {
        let mut spec = ProviderRegistry::global().get(id).unwrap().clone();
        assert_eq!(
            crate::OAuthLoginFlow::for_provider(&spec),
            Some(crate::OAuthLoginFlow::DeviceCode)
        );
        let base = spawn_mock_http_server(|i, request| {
            if i == 0 {
                assert!(request.starts_with("POST /codes "));
                return (200, "application/json", r#"{"code":"ABC-123","verificationUrl":"https://example.org/login","expiresIn":90}"#.into());
            }
            assert!(request.starts_with("GET /codes/ABC-123 "));
            match i {
                1 => (202, "application/json", String::new()),
                2 => (200, "application/json", r#"{"status":"approved","token":"fixture"}"#.into()),
                3 => (403, "application/json", String::new()),
                _ => (410, "application/json", String::new()),
            }
        }).await;
        let oauth = spec.oauth.as_mut().unwrap();
        oauth.device_url = Some(format!("{base}/codes"));
        oauth.token_url = oauth.device_url.clone();
        let client = reqwest::Client::new();
        let device = start_device_code_flow(&client, &spec).await.unwrap();
        assert_eq!(device.expires_in, 90);
        let poll = || poll_device_code_once(&client, &spec, &device.device_code);
        assert_eq!(poll().await.unwrap(), DeviceCodePollStatus::Pending);
        assert!(
            matches!(poll().await.unwrap(), DeviceCodePollStatus::Authorized(t) if t.access_token == "fixture")
        );
        for reason in ["denied", "expired"] {
            assert!(poll().await.unwrap_err().to_string().contains(reason));
        }
    }
}

#[test]
fn oauth_flow_prefers_device_for_github_and_requires_client_metadata() {
    use crate::OAuthLoginFlow;
    let registry = ProviderRegistry::global();
    for (id, expected) in [
        ("github", Some(OAuthLoginFlow::DeviceCode)),
        ("codex", Some(OAuthLoginFlow::Browser)),
        ("workbuddy", Some(OAuthLoginFlow::BrowserPolling)),
        ("codebuddy-cn", Some(OAuthLoginFlow::BrowserPolling)),
        ("codebuddy-intl", Some(OAuthLoginFlow::BrowserPolling)),
        ("cline", None),
        ("openai", None),
    ] {
        assert_eq!(
            OAuthLoginFlow::for_provider(registry.get(id).unwrap()),
            expected,
            "{id}"
        );
    }
}

#[tokio::test]
async fn tencent_login_uses_distinct_browser_sessions_and_polls_without_a_user_code() {
    for id in ["workbuddy", "codebuddy-cn", "codebuddy-intl"] {
        let base = spawn_mock_http_server(move |call, req| {
            let lower = req.to_ascii_lowercase();
            assert!(lower.contains("x-product: saas"));
            assert_eq!(
                lower.contains("x-no-authorization: true"),
                id != "workbuddy"
            );
            let body = match call {
                0 => {
                    assert!(req.starts_with("POST /state?platform=CLI "));
                    r#"{"code":0,"data":{"state":"a+b &c","authUrl":"https://example.com/signin"}}"#
                }
                1 | 2 => {
                    assert!(req.starts_with("GET /token?state=a%2Bb+%26c "));
                    if call == 1 {
                        r#"{"code":11217,"data":"pending"}"#
                    } else {
                        r#"{"code":0,"data":{"accessToken":"access","refreshToken":"refresh"}}"#
                    }
                }
                3 if id == "workbuddy" => {
                    assert!(req.starts_with("POST /token/refresh "));
                    assert!(lower.contains("x-refresh-token: refresh"));
                    r#"{"code":0,"data":{"accessToken":"updated"}}"#
                }
                _ => panic!("unexpected login request"),
            };
            (200, "application/json", body.to_string())
        })
        .await;
        let mut spec = ProviderRegistry::global().get(id).unwrap().clone();
        let oauth = spec.oauth.as_mut().unwrap();
        oauth.device_url = Some(format!("{base}/state"));
        oauth.token_url = Some(format!("{base}/token"));
        let client = reqwest::Client::new();
        let device = start_device_code_flow(&client, &spec).await.unwrap();
        assert!(device.user_code.is_empty());
        assert_eq!(device.verification_uri, "https://example.com/signin");
        let poll = || poll_device_code_once(&client, &spec, &device.device_code);
        assert_eq!(poll().await.unwrap(), DeviceCodePollStatus::Pending);
        let DeviceCodePollStatus::Authorized(token) = poll().await.unwrap() else {
            panic!("expected token");
        };
        assert_eq!(token.access_token, "access");
        if id == "workbuddy" {
            let token =
                refresh_oauth_token(&client, &spec, token.refresh_token.as_deref().unwrap())
                    .await
                    .unwrap();
            assert_eq!(token.access_token, "updated");
            assert_eq!(token.refresh_token.as_deref(), Some("refresh"));
        }
    }
}

#[test]
fn tencent_config_returns_routable_models_not_display_names_or_media() {
    use crate::headers::tencent_config_models;
    assert_eq!(
        tencent_config_models(
            r#"{"code":0,"data":{"models":{"chat-v1":{"name":"Chat V1"},"media":{"tags":["text-to-image"]}}}}"#
        ),
        ["chat-v1"]
    );
    assert_eq!(
        tencent_config_models(r#"{"models":[{"model":"chat-v2","name":"Chat V2"}]}"#),
        ["chat-v2"]
    );
}

#[tokio::test]
async fn codex_probes_use_subscription_account_and_client_version() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let claims = URL_SAFE_NO_PAD
        .encode(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"account-123"}}"#);
    let mut spec = ProviderRegistry::global().get("codex").unwrap().clone();
    let base = spawn_mock_http_server(|_, request| {
        assert!(request.starts_with("GET /models?client_version="));
        assert!(
            request
                .to_lowercase()
                .contains("chatgpt-account-id: account-123")
        );
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer fixture")
        );
        assert!(!request.contains("Windows 10.0.26200"));
        (
            200,
            "application/json",
            r#"{"models":[{"slug":"gpt-live"}]}"#.into(),
        )
    })
    .await;
    spec.models_url = Some(format!("{base}/models"));
    let mut account = ProviderAccountConfig {
        provider_id: "codex".into(),
        ..Default::default()
    };
    let token = serde_json::from_value(
        serde_json::json!({"access_token":"fixture", "id_token":format!("x.{claims}.y")}),
    )
    .unwrap();
    apply_token_to_account(&mut account, &token);
    let result = test_provider_connection(&reqwest::Client::new(), &spec, &account).await;
    assert_eq!(result.discovered_models, ["gpt-live"]);
    let req = resolve_upstream_request(&spec, &account, "gpt-live", true).unwrap();
    assert!(
        req.headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ChatGPT-Account-Id") && v == "account-123")
    );
}

#[test]
fn discovers_codex_model_slugs() {
    assert_eq!(
        crate::headers::extract_models_from_body(r#"{"models":[{"slug":"gpt-live"}]}"#),
        ["gpt-live"]
    );
}

#[test]
fn token_expiration_check_handles_none_past_within_margin_and_future() {
    assert!(!is_token_expiring_soon(None, 300));
    assert!(is_token_expiring_soon(
        Some(Utc::now() - Duration::seconds(10)),
        300
    ));
    assert!(is_token_expiring_soon(
        Some(Utc::now() + Duration::seconds(120)),
        300
    ));
    assert!(!is_token_expiring_soon(
        Some(Utc::now() + Duration::seconds(3600)),
        300
    ));
}

#[tokio::test]
async fn oauth_code_exchange_refresh_and_device_code_flows_over_http() {
    let base = spawn_mock_http_server(|call_idx, req| {
        if req.starts_with("POST /token ") {
            if req.contains("grant_type=authorization_code") {
                return (
                    200,
                    "application/json",
                    r#"{"access_token":"tok_access_1","refresh_token":"tok_refresh_1","token_type":"Bearer","expires_in":3600,"scope":"read:user"}"#.to_string(),
                );
            }
            if req.contains("grant_type=refresh_token") {
                // Intentionally omit refresh_token to verify preservation
                return (
                    200,
                    "application/json",
                    r#"{"access_token":"tok_access_2","token_type":"Bearer","expires_in":7200}"#.to_string(),
                );
            }
            if req.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code") {
                // Simulate pending -> slow_down -> authorized
                return match call_idx {
                    3 => (
                        200,
                        "application/json",
                        r#"{"error":"authorization_pending","error_description":"user has not authorized yet"}"#.to_string(),
                    ),
                    4 => (
                        200,
                        "application/json",
                        r#"{"error":"slow_down","interval":5}"#.to_string(),
                    ),
                    _ => (
                        200,
                        "application/x-www-form-urlencoded",
                        "access_token=ghu_device_tok&token_type=bearer&scope=read%3Auser".to_string(),
                    ),
                };
            }
        }
        if req.starts_with("POST /device/code ") {
            return (
                200,
                "application/json",
                r#"{"device_code":"dev_123","user_code":"ABCD-EFGH","verification_uri":"https://github.com/login/device","expires_in":60,"interval":1}"#.to_string(),
            );
        }
        (400, "application/json", r#"{"error":"invalid_request"}"#.to_string())
    })
    .await;

    let spec = ProviderSpec {
        id: "mock-oauth".to_string(),
        name: "Mock OAuth".to_string(),
        aliases: vec![],
        category: ProviderCategory::OAuth,
        auth_kind: AuthKind::OAuthPkce,
        wire_format: WireFormat::OpenAiChat,
        base_url: format!("{base}/v1/chat/completions"),
        models_url: None,
        default_models: vec![],
        capabilities: vec![Capability::Chat],
        auth_header: Some("Authorization".to_string()),
        extra_headers: IndexMap::new(),
        oauth: Some(OAuthMetadata {
            auth_url: Some(format!("{base}/authorize")),
            token_url: Some(format!("{base}/token")),
            device_url: Some(format!("{base}/device/code")),
            client_id: Some("client_abc".to_string()),
            scopes: vec!["read:user".to_string()],
            callback_port: Some(1455),
            callback_path: None,
        }),
        icon_slug: "mock".to_string(),
        website: None,
        sources: vec!["test".to_string()],
        free_tier: false,
        description: "Test OAuth provider".to_string(),
    };

    let client = reqwest::Client::new();

    // call_idx = 0: code exchange
    let token = exchange_oauth_code(
        &client,
        &spec,
        "auth_code_xyz",
        "verifier_1234567890",
        "http://127.0.0.1:1455/callback",
    )
    .await
    .expect("code exchange succeeds");
    assert_eq!(token.access_token, "tok_access_1");
    assert_eq!(token.refresh_token.as_deref(), Some("tok_refresh_1"));
    assert_eq!(token.expires_in, Some(3600));
    assert!(token.expires_at.is_some());

    // Apply to account
    let mut account = ProviderAccountConfig::default();
    apply_token_to_account(&mut account, &token);
    assert_eq!(account.oauth_access_token.as_deref(), Some("tok_access_1"));
    assert_eq!(
        account.oauth_refresh_token.as_deref(),
        Some("tok_refresh_1")
    );

    // call_idx = 1: refresh preserves previous refresh_token
    let refreshed = refresh_oauth_token(&client, &spec, "tok_refresh_1")
        .await
        .expect("refresh succeeds");
    assert_eq!(refreshed.access_token, "tok_access_2");
    assert_eq!(refreshed.refresh_token.as_deref(), Some("tok_refresh_1"));

    // call_idx = 2: start device code flow
    let device = start_device_code_flow(&client, &spec)
        .await
        .expect("device flow starts");
    assert_eq!(device.device_code, "dev_123");
    assert_eq!(device.user_code, "ABCD-EFGH");
    assert_eq!(device.verification_uri, "https://github.com/login/device");

    // call_idx = 3: pending
    assert_eq!(
        poll_device_code_once(&client, &spec, &device.device_code)
            .await
            .unwrap(),
        DeviceCodePollStatus::Pending
    );

    // call_idx = 4: slow_down
    assert_eq!(
        poll_device_code_once(&client, &spec, &device.device_code)
            .await
            .unwrap(),
        DeviceCodePollStatus::SlowDown { extra_secs: 5 }
    );

    // call_idx = 5: full poll_device_code_token succeeds (form-urlencoded fallback!)
    let device_token = poll_device_code_token(&client, &spec, &device)
        .await
        .expect("device polling succeeds");
    assert_eq!(device_token.access_token, "ghu_device_tok");
    assert_eq!(device_token.scope.as_deref(), Some("read:user"));
}

// ── 4. Upstream Request Resolution & Connection Probe Tests ────────────────────

#[test]
fn resolve_upstream_request_anthropic_openai_gemini_ollama_and_overrides() {
    let reg = ProviderRegistry::global();

    // 1. Anthropic (x-api-key + anthropic-version + anthropic-beta + account extra header override)
    let anthropic = reg.get("anthropic").unwrap();
    let mut anth_acct = ProviderAccountConfig {
        id: "acc-anth".to_string(),
        provider_id: "anthropic".to_string(),
        label: "Anthropic".to_string(),
        api_key: Some("sk-ant-test-key".to_string()),
        ..Default::default()
    };
    anth_acct
        .extra_headers
        .insert("X-Custom-Trace".to_string(), "trace-42".to_string());
    let anth_req =
        resolve_upstream_request(anthropic, &anth_acct, "claude-opus-4-8", true).unwrap();
    assert_eq!(anth_req.url, "https://api.anthropic.com/v1/messages");
    assert_eq!(anth_req.wire_format, WireFormat::AnthropicMessages);
    assert_eq!(
        find_header(&anth_req.headers, "x-api-key"),
        Some("sk-ant-test-key")
    );
    assert_eq!(
        find_header(&anth_req.headers, "anthropic-version"),
        Some("2023-06-01")
    );
    assert!(find_header(&anth_req.headers, "anthropic-beta").is_some());
    assert_eq!(
        find_header(&anth_req.headers, "accept"),
        Some("text/event-stream")
    );
    assert_eq!(
        find_header(&anth_req.headers, "x-custom-trace"),
        Some("trace-42")
    );

    // 2. OpenAI (Bearer + /v1/chat/completions)
    let openai = reg.get("openai").unwrap();
    let openai_acct = ProviderAccountConfig {
        id: "acc-oai".to_string(),
        provider_id: "openai".to_string(),
        label: "OpenAI".to_string(),
        api_key: Some("sk-openai-123".to_string()),
        ..Default::default()
    };
    let oai_req = resolve_upstream_request(openai, &openai_acct, "gpt-4o", false).unwrap();
    assert_eq!(oai_req.url, "https://api.openai.com/v1/chat/completions");
    assert_eq!(oai_req.wire_format, WireFormat::OpenAiChat);
    assert_eq!(
        find_header(&oai_req.headers, "authorization"),
        Some("Bearer sk-openai-123")
    );
    assert_eq!(
        find_header(&oai_req.headers, "accept"),
        Some("application/json")
    );

    // 3. OpenAI with custom base_url_override and wire_format_override -> Responses API
    let mut oai_override = openai_acct.clone();
    oai_override.base_url_override = Some("https://my-gateway.example.com".to_string());
    oai_override.wire_format_override = Some(WireFormat::OpenAiResponses);
    let oai_resp_req = resolve_upstream_request(openai, &oai_override, "o3", true).unwrap();
    assert_eq!(
        oai_resp_req.url,
        "https://my-gateway.example.com/v1/responses"
    );
    assert_eq!(oai_resp_req.wire_format, WireFormat::OpenAiResponses);

    // 4. Gemini non-streaming & streaming (including models/ prefix stripping)
    let gemini = reg.get("gemini").unwrap();
    let gem_acct = ProviderAccountConfig {
        id: "acc-gem".to_string(),
        provider_id: "gemini".to_string(),
        label: "Gemini".to_string(),
        api_key: Some("AIzaSyTestKey".to_string()),
        ..Default::default()
    };
    let gem_non_stream =
        resolve_upstream_request(gemini, &gem_acct, "gemini-2.5-pro", false).unwrap();
    assert_eq!(
        gem_non_stream.url,
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent?key=AIzaSyTestKey"
    );
    assert_eq!(
        find_header(&gem_non_stream.headers, "x-goog-api-key"),
        Some("AIzaSyTestKey")
    );

    let gem_stream =
        resolve_upstream_request(gemini, &gem_acct, "models/gemini-2.5-pro", true).unwrap();
    assert_eq!(
        gem_stream.url,
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse&key=AIzaSyTestKey"
    );
    assert_eq!(
        find_header(&gem_stream.headers, "accept"),
        Some("text/event-stream")
    );

    // 5. Ollama native /api/chat (no-auth, strips /v1 from catalog base_url!)
    let ollama = reg.get("ollama-local").unwrap();
    let ollama_acct = ProviderAccountConfig {
        id: "acc-ollama".to_string(),
        provider_id: "ollama-local".to_string(),
        label: "Ollama".to_string(),
        ..Default::default()
    };
    let ollama_req = resolve_upstream_request(ollama, &ollama_acct, "llama3.3", true).unwrap();
    assert_eq!(ollama_req.url, "http://localhost:11434/api/chat");
    assert_eq!(ollama_req.wire_format, WireFormat::Ollama);
    assert!(find_header(&ollama_req.headers, "authorization").is_none());

    // Ollama with custom host override and OpenAI wire format override
    let mut ollama_oai = ollama_acct.clone();
    ollama_oai.base_url_override = Some("http://192.168.1.25:11434/v1".to_string());
    ollama_oai.wire_format_override = Some(WireFormat::OpenAiChat);
    let ollama_oai_req = resolve_upstream_request(ollama, &ollama_oai, "llama3.3", false).unwrap();
    assert_eq!(
        ollama_oai_req.url,
        "http://192.168.1.25:11434/v1/chat/completions"
    );

    // 6. Custom base_url_override on Anthropic root URL
    let mut anth_custom = anth_acct.clone();
    anth_custom.base_url_override = Some("https://claude-proxy.internal/anthropic".to_string());
    let anth_custom_req =
        resolve_upstream_request(anthropic, &anth_custom, "claude-sonnet-4", false).unwrap();
    assert_eq!(
        anth_custom_req.url,
        "https://claude-proxy.internal/anthropic/v1/messages"
    );

    // 7. WebCookie provider
    let web_spec = reg.get("adapta-web").unwrap();
    let web_acct = ProviderAccountConfig {
        cookie: Some("__client=session_abc".to_string()),
        ..Default::default()
    };
    let web_req = resolve_upstream_request(web_spec, &web_acct, "adapta-one", true).unwrap();
    assert_eq!(
        find_header(&web_req.headers, "cookie"),
        Some("__client=session_abc")
    );

    // 8. Missing credential returns UrError::Auth
    let empty_acct = ProviderAccountConfig::default();
    assert!(matches!(
        resolve_upstream_request(openai, &empty_acct, "gpt-4o", false),
        Err(UrError::Auth(_))
    ));
}

#[tokio::test]
async fn opencode_free_checks_the_catalog_without_importing_paid_or_incompatible_models() {
    let base = spawn_mock_http_server(|call, request| {
        assert!(request.starts_with("GET /zen/v1/models "));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        let (kind, body) = match call {
            0 => ("application/json", r#"{"data":[
                {"id":"not-suffixed","type":"chat","api":{"chat-completions":{}},"cost":{"text":{"input":{"price":0},"output":{"price":0}}}},
                {"id":"paid-free","type":"chat","api":{"chat-completions":{}},"cost":{"text":{"input":{"price":1},"output":{"price":0}}}},
                {"id":"responses-free","type":"chat","api":{"responses":{}},"cost":{"text":{"input":{"price":0},"output":{"price":0}}}},
                {"id":"unknown-price","type":"chat","api":{"chat-completions":{}}}
            ]}"#),
            1 => ("text/html", "<html>Not a catalog</html>"),
            _ => ("application/json", r#"{"data":[]}"#),
        };
        (200, kind, body.to_string())
    }).await;
    let mut spec = ProviderRegistry::global().get("opencode").unwrap().clone();
    assert_eq!(
        spec.models_url.as_deref(),
        Some("https://opencode.ai/zen/v1/models")
    );
    spec.models_url = Some(format!("{base}/zen/v1/models"));
    let account = ProviderAccountConfig {
        provider_id: "opencode".into(),
        ..Default::default()
    };
    let client = reqwest::Client::new();
    let result = test_provider_connection(&client, &spec, &account).await;
    assert!(result.ok);
    assert_eq!(result.discovered_models, ["not-suffixed"]);
    assert!(result.message.contains("limits inference"));
    assert!(!test_provider_connection(&client, &spec, &account).await.ok);
    let empty = test_provider_connection(&client, &spec, &account).await;
    assert!(empty.ok && empty.discovered_models.is_empty());
}

#[tokio::test]
async fn test_provider_connection_discovers_models_and_handles_errors() {
    let base = spawn_mock_http_server(|_idx, req| {
        if req.starts_with("GET /v1/models ") {
            if req
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-good")
            {
                return (
                    200,
                    "application/json",
                    r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"o3-mini"}]}"#.to_string(),
                );
            }
            return (
                401,
                "application/json",
                r#"{"error":{"message":"invalid api key"}}"#.to_string(),
            );
        }
        if req.starts_with("GET /api/tags ") {
            return (
                200,
                "application/json",
                r#"{"models":[{"name":"qwen3:32b"},{"name":"nomic-embed-text"}]}"#.to_string(),
            );
        }
        (
            404,
            "application/json",
            r#"{"error":"not found"}"#.to_string(),
        )
    })
    .await;

    let reg = ProviderRegistry::global();
    let client = reqwest::Client::new();

    // OpenAI success against mock server via base_url_override
    let openai = reg.get("openai").unwrap();
    let good_acct = ProviderAccountConfig {
        api_key: Some("sk-good".to_string()),
        base_url_override: Some(format!("{base}/v1")),
        ..Default::default()
    };
    let ok_res = test_provider_connection(&client, openai, &good_acct).await;
    assert!(ok_res.ok, "expected ok: {}", ok_res.message);
    assert_eq!(ok_res.status_code, Some(200));
    assert_eq!(ok_res.discovered_models, vec!["gpt-4o", "o3-mini"]);

    assert!(ok_res.message.contains("Inference not tested"));
    let error_base = spawn_mock_http_server(|_, _| {
        (
            200,
            "application/json",
            r#"{"error":{"message":"denied"}}"#.into(),
        )
    })
    .await;
    let denied = ProviderAccountConfig {
        base_url_override: Some(format!("{error_base}/v1")),
        ..good_acct.clone()
    };
    assert!(!test_provider_connection(&client, openai, &denied).await.ok);

    // OpenAI 401 failure
    let bad_acct = ProviderAccountConfig {
        api_key: Some("sk-wrong".to_string()),
        base_url_override: Some(format!("{base}/v1")),
        ..Default::default()
    };
    let fail_res = test_provider_connection(&client, openai, &bad_acct).await;
    assert!(!fail_res.ok);
    assert_eq!(fail_res.status_code, Some(401));
    assert!(fail_res.discovered_models.is_empty());

    // Ollama /api/tags discovery
    let ollama = reg.get("ollama-local").unwrap();
    let ollama_acct = ProviderAccountConfig {
        base_url_override: Some(base.clone()),
        ..Default::default()
    };
    let ollama_res = test_provider_connection(&client, ollama, &ollama_acct).await;
    assert!(ollama_res.ok, "expected ollama ok: {}", ollama_res.message);
    assert_eq!(
        ollama_res.discovered_models,
        vec!["qwen3:32b", "nomic-embed-text"]
    );
}

// ── 5. Local Credential Discovery Tests ────────────────────────────────────────

#[test]
fn all_well_known_env_var_providers_exist_in_global_catalog() {
    let reg = ProviderRegistry::global();
    for mapping in LocalCredentialDiscovery::well_known_env_vars() {
        assert!(
            reg.get(mapping.provider_id).is_some(),
            "WELL_KNOWN_ENV_VARS provider '{}' (env {}) missing from catalog!",
            mapping.provider_id,
            mapping.env_var
        );
    }
}

#[test]
fn local_discovery_from_env_deduplicates_normalizes_and_builds_accounts() {
    let mut mock_env: HashMap<&str, &str> = HashMap::new();
    mock_env.insert("ANTHROPIC_API_KEY", "sk-ant-1234567890abcdef");
    mock_env.insert("OPENAI_API_KEY", "sk-proj-abcdef123456");
    mock_env.insert("GEMINI_API_KEY", "AIza-primary");
    mock_env.insert("GOOGLE_API_KEY", "AIza-secondary-should-dedup");
    mock_env.insert("DEEPSEEK_API_KEY", "   "); // whitespace-only ignored
    mock_env.insert("OLLAMA_HOST", "127.0.0.1:11434");

    let discovered = LocalCredentialDiscovery::discover_from_env_with(|var| {
        mock_env.get(var).map(|v| (*v).to_string())
    });

    assert_eq!(discovered.len(), 4);

    let anth = discovered
        .iter()
        .find(|d| d.provider_id == "anthropic")
        .unwrap();
    assert_eq!(anth.source, DiscoverySource::EnvVar);
    assert_eq!(anth.source_detail, "env:ANTHROPIC_API_KEY");
    assert_eq!(anth.masked_api_key().as_deref(), Some("sk-a...cdef"));
    assert_eq!(
        anth.to_account_config().api_key.as_deref(),
        Some("sk-ant-1234567890abcdef")
    );
    assert_eq!(
        anth.to_env_ref_account_config().api_key.as_deref(),
        Some("${ANTHROPIC_API_KEY}")
    );

    let gem = discovered
        .iter()
        .find(|d| d.provider_id == "gemini")
        .unwrap();
    assert_eq!(
        gem.api_key.as_deref(),
        Some("AIza-primary"),
        "GEMINI_API_KEY must take precedence over GOOGLE_API_KEY"
    );

    let ollama = discovered
        .iter()
        .find(|d| d.provider_id == "ollama-local")
        .unwrap();
    assert_eq!(
        ollama.base_url_override.as_deref(),
        Some("http://127.0.0.1:11434")
    );
    assert!(ollama.api_key.is_none());
}

#[tokio::test]
async fn local_discovery_probes_ollama_and_lm_studio_endpoints() {
    let ollama_base = spawn_mock_http_server(|_idx, req| {
        if req.starts_with("GET /api/tags ") {
            (
                200,
                "application/json",
                r#"{"models":[{"name":"llama3.3:latest"},{"name":"deepseek-r1:14b"}]}"#.to_string(),
            )
        } else {
            (404, "application/json", "{}".to_string())
        }
    })
    .await;

    let lm_studio_base = spawn_mock_http_server(|_idx, req| {
        if req.starts_with("GET /v1/models ") {
            (
                200,
                "application/json",
                r#"{"data":[{"id":"qwen2.5-coder-32b-instruct"}]}"#.to_string(),
            )
        } else {
            (404, "application/json", "{}".to_string())
        }
    })
    .await;

    let client = reqwest::Client::new();

    let ollama = LocalCredentialDiscovery::probe_ollama(&client, Some(&ollama_base))
        .await
        .expect("should discover local Ollama");
    assert_eq!(ollama.provider_id, "ollama-local");
    assert_eq!(ollama.source, DiscoverySource::LocalOllama);
    assert_eq!(
        ollama.discovered_models,
        vec!["llama3.3:latest", "deepseek-r1:14b"]
    );

    let lm = LocalCredentialDiscovery::probe_lm_studio(&client, Some(&lm_studio_base))
        .await
        .expect("should discover local LM Studio");
    assert_eq!(lm.provider_id, "lm-studio");
    assert_eq!(lm.source, DiscoverySource::LocalLmStudio);
    assert_eq!(
        lm.base_url_override.as_deref(),
        Some(format!("{lm_studio_base}/v1").as_str())
    );
    assert_eq!(lm.discovered_models, vec!["qwen2.5-coder-32b-instruct"]);
}

#[test]
fn model_choices_keep_first_seen_order_across_accounts() {
    let account = ProviderAccountConfig {
        provider_id: "custom-ordered".into(),
        enabled: true,
        models: vec![" b ".into(), "a".into(), "b".into()],
        ..Default::default()
    };
    let mut second = account.clone();
    second.models = vec!["*".into(), "c".into()];
    let choices = crate::configured_model_providers(&[account, second], |_| {
        Some(vec!["a".into(), "d".into(), " b".into()])
    });
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].models, ["b", "a", "c", "d"]);
    assert!(choices[0].accepts_custom_model);
}
