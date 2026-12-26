//! Explicit, billable model checks through the same gateway as an agent.
use serde_json::{Value, json};

pub async fn probe(
    client: &reqwest::Client,
    url: &str,
    key: Option<&str>,
    target: &str,
) -> &'static str {
    let mut request = client
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .json(&json!({
            "model": target, "stream":false, "max_tokens":32,
            "messages":[{"role":"user","content":"Reply with only OK."}]
        }));
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = match request.send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return "Timed out",
        Err(_) => return "Gateway unavailable",
    };
    match response.status().as_u16() {
        401 | 403 => return "Auth failed",
        402 => return "No credits",
        429 => return "Rate limited",
        200 => (),
        _ => return "Failed",
    }
    let field = |k: &str| {
        response
            .headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let routed = format!("{}/{}", field("x-ur-provider"), field("x-ur-model"));
    if routed != target
        && !target
            .strip_prefix(&routed)
            .is_some_and(|s| s.starts_with('(') && s.ends_with(')'))
    {
        return "Rerouted";
    }
    if let Some(model) = target.strip_prefix("mel/")
        && model != "auto"
        && !model.starts_with("auto-")
    {
        match field("x-ur-mel-model") {
            "" => return "Unverified",
            actual if actual != model => return "Rerouted",
            _ => (),
        }
    }
    match response.json::<Value>().await {
        Ok(v)
            if v["choices"][0]["message"]["content"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()) =>
        {
            "Passed"
        }
        _ => "No text",
    }
}
