//! Read-only provider balances. Local rate limits are tracked separately.
use chrono::{DateTime, Local};
use serde_json::Value;
use ur_core::ProviderAccountConfig;

/// A stable display reference derived only from the local connection ID, never a credential.
pub fn reference(account: &ProviderAccountConfig) -> String {
    let code = account.id.bytes().fold(2166136261u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16777619)
    });
    format!("{} · #{code:08X}", account.provider_id)
}

fn identity(data: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some((user, domain)) = data["email"].as_str().and_then(|s| s.split_once('@'))
        && !user.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
    {
        let prefix: String = user
            .chars()
            .take(2.min(user.chars().count().saturating_sub(1)))
            .collect();
        parts.push(format!("{prefix}•••@{domain}"));
    }
    if let Some(plan) = data["plan_type"].as_str().or_else(|| data["plan"].as_str())
        && !plan.is_empty()
        && plan.len() <= 40
        && !plan.contains('@')
    {
        parts.push(plan.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn supported(account: &ProviderAccountConfig) -> bool {
    endpoint(account).is_some()
}

// A protocol match is not a billing relationship. Never forward a custom
// endpoint's credential to the provider named by its compatibility preset.
fn endpoint(a: &ProviderAccountConfig) -> Option<&'static str> {
    if !a.enabled
        || a.base_url_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    let oauth = a
        .oauth_access_token
        .as_deref()
        .is_some_and(|v| !v.trim().is_empty());
    let key = a.api_key.as_deref().is_some_and(|v| !v.trim().is_empty());
    match a.provider_id.as_str() {
        "codex" | "chatgpt" if oauth => Some("https://chatgpt.com/backend-api/wham/usage"),
        "mel" if oauth || (key && !a.api_key.as_deref()?.trim().starts_with("melk_")) => {
            Some("https://relay.openmel.dev/v1/me")
        }
        "claude" if oauth => Some("https://api.anthropic.com/api/oauth/usage"),
        "opencode-go" if key => Some("https://opencode.ai/zen/go/v1/usage"),
        "deepseek" if key => Some("https://api.deepseek.com/user/balance"),
        "openrouter" if key => Some("https://openrouter.ai/api/v1/key"),
        _ => None,
    }
}

fn window(v: &Value, default: &str) -> Option<String> {
    let used = v["used_percent"].as_f64()?;
    if !(0.0..=100.0).contains(&used) {
        return None;
    }
    let name = match v["limit_window_seconds"].as_u64() {
        Some(604800) => "Week".into(),
        Some(n) if n > 0 && n % 3600 == 0 => format!("{}h", n / 3600),
        Some(n) if n > 0 => format!("{}m", n / 60),
        _ => default.into(),
    };
    let reset = v["reset_at"]
        .as_i64()
        .and_then(|n| DateTime::from_timestamp(n, 0))
        .map(|d| format!(" · resets {}", d.with_timezone(&Local).format("%a %H:%M")))
        .unwrap_or_default();
    Some(format!(
        "{name}: {:.0}% left{reset}",
        (100.0 - used).clamp(0.0, 100.0)
    ))
}

fn describe(provider: &str, v: &Value) -> Option<String> {
    if provider == "openrouter" {
        let remaining = v["data"]["limit_remaining"].as_f64()?;
        return Some(format!("${remaining:.2} key limit remaining"));
    }
    if provider == "deepseek" {
        let balances: Vec<_> = v["balance_infos"]
            .as_array()?
            .iter()
            .filter_map(|b| {
                let currency = b["currency"].as_str()?;
                let amount = b["total_balance"].as_str()?.parse::<f64>().ok()?;
                amount
                    .is_finite()
                    .then(|| format!("{amount} {currency} remaining"))
            })
            .collect();
        return (!balances.is_empty()).then(|| balances.join(" · "));
    }
    if matches!(provider, "claude" | "opencode-go") {
        let windows = if provider == "claude" {
            vec![("5h", &v["five_hour"]), ("Week", &v["seven_day"])]
        } else {
            let u = &v["usage"];
            vec![
                ("5h", &u["rolling"]),
                ("Week", &u["weekly"]),
                ("Month", &u["monthly"]),
            ]
        };
        let parts: Vec<_> = windows
            .into_iter()
            .filter_map(|(name, w)| {
                let (used, reset) = if provider == "claude" {
                    (w["utilization"].as_f64()?, &w["resets_at"])
                } else {
                    let used = match w["status"].as_str()? {
                        "rate-limited" => 100.0,
                        "ok" => w["percent"].as_f64()?,
                        _ => return None,
                    };
                    (used, &w["resetsAt"])
                };
                let epoch = reset
                    .as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.timestamp());
                window(
                    &serde_json::json!({"used_percent":used,"reset_at":epoch}),
                    name,
                )
            })
            .collect();
        return (!parts.is_empty()).then(|| parts.join("  /  "));
    }
    if provider == "mel" {
        let mut balances = vec![];
        if let Some(n) = v["credits_remaining"].as_f64() {
            if n == -1.0 {
                return Some("Unlimited credits".into());
            }
            balances.push(format!("{n} credits left"));
        }
        if let Some(n) = v["personal_remaining"].as_f64() {
            balances.push(format!("{n} personal"));
        }
        if balances.is_empty() {
            return None;
        }
        if let Some(date) = v["credits_reset_at"]
            .as_str()
            .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        {
            balances.push(format!(
                "resets {}",
                date.with_timezone(&Local).format("%b %d %H:%M")
            ));
        }
        return Some(balances.join(" · "));
    }
    let rate = &v["rate_limit"];
    let parts: Vec<_> = [
        window(&rate["primary_window"], "Primary"),
        window(&rate["secondary_window"], "Secondary"),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("  /  "))
}

async fn fetch(
    client: &reqwest::Client,
    a: &ProviderAccountConfig,
) -> Result<(String, Option<String>), &'static str> {
    let spec = ur_providers::ProviderRegistry::global()
        .get(&a.provider_id)
        .ok_or("Unknown provider")?;
    let resolved = ur_providers::resolve_upstream_request(spec, a, "auto", false)
        .map_err(|_| "Sign in to check quota")?;
    let url = endpoint(a).ok_or("No supported quota source")?;
    let mut request = client.get(url).timeout(std::time::Duration::from_secs(10));
    if a.provider_id == "claude" {
        request = request.header("anthropic-beta", "oauth-2025-04-20");
    }
    for (name, value) in resolved.headers {
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "authorization" | "chatgpt-account-id" | "user-agent" | "originator"
        ) {
            request = request.header(name, value);
        }
    }
    let response = request
        .send()
        .await
        .map_err(|_| "Quota service unavailable")?;
    match response.status().as_u16() {
        401 => return Err("Check account credentials"),
        403 => return Err("Quota access denied"),
        429 => return Err("Quota check rate limited"),
        200 => (),
        _ => return Err("Quota service unavailable"),
    }
    let data = response
        .json::<Value>()
        .await
        .map_err(|_| "Invalid quota response")?;
    let summary = describe(&a.provider_id, &data).ok_or("No quota reported for this account")?;
    Ok((summary, identity(&data)))
}

pub fn refresh(state: &ur_gateway::GatewayState, handle: &rune::AppHandle<crate::state::AppState>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GENERATION: AtomicU64 = AtomicU64::new(1);
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    handle.update(move |s, _| s.quota_generation = generation);
    for account in state
        .current_config()
        .providers
        .into_iter()
        .filter(supported)
    {
        let client = state.http_client.clone();
        let handle = handle.clone();
        tokio::spawn(async move {
            let (summary, identity) = match fetch(&client, &account).await {
                Ok((value, identity)) => (
                    format!("{value} · checked {}", Local::now().format("%H:%M")),
                    identity,
                ),
                Err(reason) => (reason.to_owned(), None),
            };
            handle.update(move |s, _| {
                if s.quota_generation == generation
                    && s.config.providers.iter().any(|a| {
                        supported(a)
                            && a.provider_id == account.provider_id
                            && a.id == account.id
                            && a.oauth_access_token == account.oauth_access_token
                            && a.api_key == account.api_key
                    })
                {
                    s.account_identities.remove(&account.id);
                    if let Some(label) = identity {
                        s.account_identities.insert(account.id.clone(), label);
                    }
                    s.account_quotas.insert(account.id, summary);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    #[ignore = "requires a local account database and makes authenticated quota GETs"]
    async fn check_configured_balances() {
        let db = std::env::var_os("UR_QUOTA_CHECK_DB").unwrap();
        let storage = ur_storage::Storage::open(std::path::Path::new(&db)).unwrap();
        let client = reqwest::Client::new();
        for a in storage
            .list_provider_accounts()
            .unwrap()
            .iter()
            .filter(|a| supported(a))
        {
            let status = fetch(&client, a)
                .await
                .map(|_| "reported")
                .unwrap_or_else(|e| e);
            println!("{}: {status}", a.provider_id);
        }
    }

    #[test]
    fn same_label_accounts_have_distinct_stable_references() {
        let mut a = ProviderAccountConfig {
            id: "one".into(),
            provider_id: "chatgpt".into(),
            label: "ChatGPT".into(),
            ..Default::default()
        };
        let first = reference(&a);
        a.id = "two".into();
        assert_ne!(first, reference(&a));
        a.id = "one".into();
        a.label = "Office".into();
        assert_eq!(first, reference(&a));
        assert_eq!(
            identity(&json!({"email":"alice@example.org","plan_type":"plus"})).as_deref(),
            Some("al•••@example.org · plus")
        );
        assert_eq!(identity(&json!({})), None);
    }

    #[test]
    fn only_check_eligible_accounts() {
        let mut a = ProviderAccountConfig {
            enabled: true,
            api_key: Some("fixture".into()),
            ..Default::default()
        };
        for id in [
            "opencode",
            "opencode-zen",
            "openai",
            "chatgpt",
            "workbuddy",
            "anthropic",
            "claude",
            "ollama-local",
        ] {
            a.provider_id = id.into();
            assert!(!supported(&a), "{id}");
        }
        for id in ["opencode-go", "deepseek", "openrouter"] {
            a.provider_id = id.into();
            assert!(supported(&a));
        }
        a.oauth_access_token = Some("fixture".into());
        for id in ["claude", "chatgpt", "codex", "mel"] {
            a.provider_id = id.into();
            assert!(supported(&a));
        }
        a.base_url_override = Some("https://example.org".into());
        assert!(!supported(&a));
        a.base_url_override = None;
        a.enabled = false;
        assert!(!supported(&a));
    }

    #[test]
    fn quotas_distinguish_zero_unreported_and_limited() {
        assert_eq!(
            describe("openrouter", &json!({"data":{"limit_remaining":null}})),
            None
        );
        assert_eq!(
            describe("openrouter", &json!({"data":{"limit_remaining":0}})).unwrap(),
            "$0.00 key limit remaining"
        );
        assert_eq!(
            describe(
                "deepseek",
                &json!({"balance_infos":[{"currency":"USD","total_balance":"0.41"}]})
            )
            .unwrap(),
            "0.41 USD remaining"
        );
        assert_eq!(
            describe(
                "opencode-go",
                &json!({"usage":{"rolling":{"status":"rate-limited","percent":95}}})
            )
            .unwrap(),
            "5h: 0% left"
        );
        assert_eq!(
            describe("claude", &json!({"seven_day":{"utilization":36}})).unwrap(),
            "Week: 64% left"
        );
        assert_eq!(
            describe(
                "codex",
                &json!({"rate_limit":{"primary_window":{"used_percent":-1}}})
            ),
            None
        );
    }

    #[test]
    fn separate_windows_and_missing_data() {
        let data = json!({"rate_limit":{"primary_window":{"used_percent":21,"limit_window_seconds":18000},"secondary_window":{"used_percent":100,"limit_window_seconds":604800}}});
        assert_eq!(
            describe("chatgpt", &data).unwrap(),
            "5h: 79% left  /  Week: 0% left"
        );
        assert_eq!(describe("codex", &json!({})), None);
        assert_eq!(
            describe("mel", &json!({"credits_remaining":0})).unwrap(),
            "0 credits left"
        );
        assert_eq!(
            describe("mel", &json!({"credits_remaining":-1})).unwrap(),
            "Unlimited credits"
        );
    }
}
