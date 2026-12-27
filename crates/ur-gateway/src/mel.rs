//! Mel's one-leg relay API, not the local MCP task runner.
use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt};
use serde_json::{Value, json};
use ur_core::{UrError, UrResult};
use uuid::Uuid;

pub fn request(
    chat: Value,
    storage: &ur_storage::Storage,
    turn: &str,
    effort: Option<&str>,
) -> UrResult<Value> {
    // Keep a pseudonymous installation ID rather than forwarding local account names.
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let device = {
        let _guard = LOCK.lock();
        match storage.kv_get("mel.device-id")? {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4().to_string();
                storage.kv_set("mel.device-id", &id)?;
                id
            }
        }
    };
    let messages = chat["messages"]
        .as_array()
        .ok_or_else(|| UrError::validation("Mel requires messages"))?;
    if messages.iter().any(|m| {
        m["content"]
            .as_array()
            .is_some_and(|a| a.iter().any(|b| b["type"] != "text"))
    }) {
        return Err(UrError::validation(
            "Mel relay accepts text and tool messages only",
        ));
    }
    let tools: Vec<_> = chat["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| &t["function"])
        .collect();
    let mut payload = json!({"model":chat["model"],"messages":messages,"tools":tools,"device_id":device,"turn_id":turn,"conversation_id":turn,"reasoning":effort,"autonomous":false});
    if let Some(bias) = match chat["model"].as_str() {
        Some("auto-balanced") => Some("responsive"),
        Some("auto-cost-efficient") => Some("cost-efficient"),
        Some("auto-genius") => Some("genius"),
        Some("auto-open-weights") => Some("open-weights"),
        _ => None,
    } {
        payload["model"] = json!("auto");
        payload["bias"] = json!(bias);
    }
    Ok(payload)
}

fn chunk(line: &[u8]) -> Result<Option<Value>, String> {
    let event: Value = serde_json::from_slice(line).map_err(|_| "Malformed Mel relay event")?;
    let mut delta = json!({});
    let mut finish = None;
    match event["event"].as_str() {
        Some("token") => delta["content"] = event["text"].clone(),
        Some("thinking") => delta["reasoning_content"] = event["text"].clone(),
        Some("done") => finish = Some("stop"),
        Some("tool_calls") => {
            let calls = event["calls"]
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or("Missing Mel tool calls")?;
            delta["tool_calls"] = Value::Array(calls.iter().enumerate().map(|(i,c)| json!({"index":i,"type":"function","id":c["id"],"function":{"name":c["name"],"arguments":c["arguments"]}})).collect());
            finish = Some("tool_calls");
        }
        Some("error") => return Err("Mel relay reported a failed turn".into()),
        _ => return Ok(None),
    }
    let mut result = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    if event["usage"].is_object() {
        result["usage"] = event["usage"].clone();
        result["usage"]["prompt_tokens_details"] =
            json!({"cached_tokens":event["usage"]["cached_tokens"]});
    }
    Ok(Some(result))
}

pub fn collect(body: &str) -> Result<Value, String> {
    let mut text = String::new();
    let mut thinking = String::new();
    let mut resolved = None;
    for line in body.lines().filter(|l| !l.trim().is_empty()) {
        if (line.contains("\"meta\"") || line.contains("\"router\""))
            && let Ok(event) = serde_json::from_str::<Value>(line)
            && matches!(event["event"].as_str(), Some("meta" | "router"))
            && let Some(model) = event["model"].as_str()
        {
            resolved = Some(model.to_owned());
        }
        let Some(mut part) = chunk(line.as_bytes())? else {
            continue;
        };
        let choice = &mut part["choices"][0];
        let mut delta = choice["delta"].take();
        text.push_str(delta["content"].as_str().unwrap_or_default());
        thinking.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
        if !choice["finish_reason"].is_null() {
            delta["role"] = json!("assistant");
            delta["content"] = json!(text);
            if !thinking.is_empty() {
                delta["reasoning_content"] = json!(thinking);
            }
            choice["message"] = delta;
            part["id"] = json!(Uuid::new_v4());
            if let Some(model) = resolved {
                part["model"] = json!(model);
            }
            return Ok(part);
        }
    }
    Err("Mel closed before a terminal event".into())
}

#[test]
fn tool_calls_and_incomplete_turns() {
    let body = collect(
        r#"{"event":"tool_calls","calls":[{"id":"call_1","name":"lookup","arguments":"{}"}]}"#,
    )
    .unwrap();
    assert_eq!(
        body["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
    assert!(collect(r#"{"event":"token","text":"partial"}"#).is_err());
    assert!(collect(r#"{"event":"error","message":"failed"}"#).is_err());
}

pub fn stream<S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin>(
    source: S,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> {
    futures::stream::unfold(
        (source, BytesMut::new(), false),
        |(mut source, mut buf, finished)| async move {
            if finished {
                return None;
            }
            let mut scanned = 0;
            loop {
                let line = if let Some(i) = buf[scanned..].iter().position(|&b| b == b'\n') {
                    let line = buf.split_to(scanned + i + 1);
                    scanned = 0;
                    line
                } else {
                    match source.next().await {
                        Some(Ok(bytes)) if buf.len() + bytes.len() <= 8 * 1024 * 1024 => {
                            scanned = buf.len();
                            buf.extend_from_slice(&bytes);
                            continue;
                        }
                        Some(Err(e)) => return Some((Err(e), (source, buf, true))),
                        None if !buf.is_empty() => std::mem::take(&mut buf),
                        _ => BytesMut::new(),
                    }
                };
                if !line.is_empty() && line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let (data, end) = match chunk(&line) {
                    Ok(None) => continue,
                    Ok(Some(v)) => {
                        let end = !v["choices"][0]["finish_reason"].is_null();
                        (v, end)
                    }
                    Err(_) => (
                        json!({"error":{"message":"Mel relay failed or stream ended unexpectedly"}}),
                        true,
                    ),
                };
                let suffix = if end { "data: [DONE]\n\n" } else { "" };
                return Some((
                    Ok(Bytes::from(format!("data: {data}\n\n{suffix}"))),
                    (source, buf, end),
                ));
            }
        },
    )
}

#[tokio::test]
async fn relay_handles_split_and_coalesced_lines() {
    let data =
        "\n{\"event\":\"meta\"}\r\n{\"event\":\"token\",\"text\":\"雪\"}\n{\"event\":\"done\"}";
    for size in [1, 8, data.len()] {
        let source = futures::stream::iter(
            data.as_bytes()
                .chunks(size)
                .map(|b| Ok(Bytes::copy_from_slice(b))),
        );
        let frames = stream(source).collect::<Vec<_>>().await;
        assert_eq!(frames.len(), 2);
        assert!(
            std::str::from_utf8(frames[0].as_ref().unwrap())
                .unwrap()
                .contains('雪')
        );
        assert!(frames[1].as_ref().unwrap().ends_with(b"data: [DONE]\n\n"));
    }
}
