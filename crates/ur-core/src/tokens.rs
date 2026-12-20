//! Fast zero-dependency token estimator for text, images (PNG/JPEG/GIF/WebP), and LLM requests.
//!
//! Inspired by Claude Code Router v3's `token-estimator.ts`, designed for sub-millisecond
//! routing heuristics (e.g. `long_context_threshold` detection) without loading a BPE tokenizer.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

use crate::protocol::{CanonicalRequest, ContentPart};

/// Default fallback token estimate for an image whose dimensions cannot be decoded.
pub const DEFAULT_IMAGE_TOKENS: u64 = 1_024;

/// Low-detail fixed image token cost (OpenAI `detail: "low"`).
pub const LOW_DETAIL_IMAGE_TOKENS: u64 = 85;

/// Estimate token count for arbitrary text.
///
/// Uses `ceil((ascii_words + cjk_chars) * 1.15)` plus a punctuation/code/long-identifier heuristic
/// that closely tracks `cl100k_base` / Claude tokenizers across English prose, CJK text, and source code.
pub fn estimate_text_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }

    let mut word_units: f64 = 0.0;
    let mut cjk_chars: f64 = 0.0;
    let mut code_punct_units: f64 = 0.0;
    let mut in_word = false;
    let mut current_word_len: usize = 0;

    let flush_word = |word_len: usize, units: &mut f64| {
        if word_len > 0 {
            *units += 1.0;
            // Long unbroken identifiers, URLs, hex hashes, or minified blobs split into ~4-char BPE pieces.
            if word_len > 12 {
                *units += ((word_len - 12) as f64 / 4.0).ceil();
            }
        }
    };

    for ch in text.chars() {
        if is_cjk(ch) {
            if in_word {
                flush_word(current_word_len, &mut word_units);
                in_word = false;
                current_word_len = 0;
            }
            cjk_chars += 1.0;
        } else if ch.is_alphanumeric() {
            in_word = true;
            current_word_len += 1;
        } else {
            if in_word {
                flush_word(current_word_len, &mut word_units);
                in_word = false;
                current_word_len = 0;
            }
            if !ch.is_whitespace() {
                if ch.is_ascii_punctuation() {
                    // Code brackets, operators, quotes, and delimiters average ~0.5 tokens each.
                    code_punct_units += 0.5;
                } else {
                    // Emoji and non-ASCII symbols often occupy 1-2 tokens.
                    code_punct_units += 1.5;
                }
            }
        }
    }

    if in_word {
        flush_word(current_word_len, &mut word_units);
    }

    let base = ((word_units + cjk_chars) * 1.15).ceil();
    let extra = code_punct_units.floor();
    let total = (base + extra) as u64;
    total.max(1)
}

/// Returns `true` if `ch` is a CJK ideograph, Kana, Hangul syllable, or fullwidth CJK punctuation.
#[inline]
fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F // CJK Symbols and Punctuation
            | 0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xFF00..=0xFFEF // Halfwidth and Fullwidth Forms
            | 0x20000..=0x2A6DF // CJK Extension B
    )
}

/// Compute tile-based vision token count from image pixel dimensions `(width, height)`.
///
/// Mirrors the standard 512px tile vision formula:
/// 1. Scale down proportionally so the longest side is `<= 2048`.
/// 2. Scale down proportionally so the shortest side is `<= 768`.
/// 3. Count 512x512 tiles: `85 + 170 * tiles_x * tiles_y`.
pub fn estimate_image_tokens_for_dimensions(width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 {
        return DEFAULT_IMAGE_TOKENS;
    }

    let mut w = width as f64;
    let mut h = height as f64;

    // Fit within 2048x2048
    let max_dim = w.max(h);
    if max_dim > 2048.0 {
        let scale = 2048.0 / max_dim;
        w *= scale;
        h *= scale;
    }

    // Fit shortest side to 768
    let min_dim = w.min(h);
    if min_dim > 768.0 {
        let scale = 768.0 / min_dim;
        w *= scale;
        h *= scale;
    }

    let tiles_x = (w / 512.0).ceil().max(1.0) as u64;
    let tiles_y = (h / 512.0).ceil().max(1.0) as u64;

    85 + 170 * tiles_x * tiles_y
}

/// Parse pixel `(width, height)` from raw PNG, JPEG, GIF, or WebP binary headers.
pub fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // 1. PNG: 8-byte signature + IHDR chunk (width at 16..20, height at 20..24)
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }

    // 2. GIF87a / GIF89a: width LE u16 at 6..8, height LE u16 at 8..10
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }

    // 3. WebP (VP8, VP8L, VP8X)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8 " => {
                if bytes[23] == 0x9D && bytes[24] == 0x01 && bytes[25] == 0x2A {
                    let width = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
                    let height = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
                    if width > 0 && height > 0 {
                        return Some((width, height));
                    }
                }
            }
            b"VP8L" => {
                if bytes[20] == 0x2F {
                    let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                    let width = (bits & 0x3FFF) + 1;
                    let height = ((bits >> 14) & 0x3FFF) + 1;
                    return Some((width, height));
                }
            }
            b"VP8X" => {
                let width = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
                let height = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
                return Some((width, height));
            }
            _ => {}
        }
    }

    // 4. JPEG: walk marker segments looking for SOF0..SOF15 (excluding DHT/JPG/DAC)
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i < bytes.len() {
            // Find marker prefix 0xFF
            while i < bytes.len() && bytes[i] != 0xFF {
                i += 1;
            }
            // Skip fill 0xFF bytes
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }

            let marker = bytes[i];
            i += 1;

            // EOI or Start of Scan — frame dimensions will not appear after SOS
            if marker == 0xD9 || marker == 0xDA {
                break;
            }

            // Standalone markers with no length field
            if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
                continue;
            }

            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 {
                break;
            }

            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof {
                if i + 7 <= bytes.len() {
                    let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                    let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                    if width > 0 && height > 0 {
                        return Some((width, height));
                    }
                }
                break;
            }

            i = i.saturating_add(seg_len);
        }
    }

    None
}

/// Estimate vision tokens from a base64-encoded image string (raw base64 or `data:image/...;base64,...`).
///
/// Decodes image headers for PNG, JPEG, GIF, and WebP to compute tile-based token count,
/// falling back to `1024` if decoding or header parsing fails.
pub fn estimate_image_tokens_from_base64(b64: &str) -> u64 {
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return DEFAULT_IMAGE_TOKENS;
    }

    // Strip optional data URI prefix (`data:image/png;base64,...`)
    let payload = if let Some((_, rest)) = trimmed.split_once(";base64,") {
        rest
    } else if let Some((_, rest)) = trimmed.split_once(',') {
        if trimmed.starts_with("data:") {
            rest
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    // Strip embedded whitespace/newlines if present
    let cleaned: String = if payload.bytes().any(|b| b.is_ascii_whitespace()) {
        payload
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect()
    } else {
        payload.to_string()
    };

    let bytes = STANDARD
        .decode(&cleaned)
        .or_else(|_| STANDARD_NO_PAD.decode(cleaned.trim_end_matches('=')))
        .ok();

    match bytes.and_then(|b| parse_image_dimensions(&b)) {
        Some((w, h)) => estimate_image_tokens_for_dimensions(w, h),
        None => DEFAULT_IMAGE_TOKENS,
    }
}

/// Estimate total input tokens across an arbitrary Anthropic Messages or OpenAI Chat/Responses JSON request.
pub fn estimate_request_tokens(req: &serde_json::Value) -> u64 {
    let Some(obj) = req.as_object() else {
        return 0;
    };

    let mut total: u64 = 0;

    // 1. System prompt (Anthropic `system` string/blocks or OpenAI Responses `instructions`)
    if let Some(sys) = obj.get("system") {
        total = total.saturating_add(estimate_content_value(sys));
    }
    if let Some(instructions) = obj.get("instructions") {
        total = total.saturating_add(estimate_content_value(instructions));
    }

    // 2. Messages array (Anthropic & OpenAI Chat)
    if let Some(messages) = obj.get("messages").and_then(|v| v.as_array()) {
        for msg in messages {
            total = total.saturating_add(4); // per-message framing overhead
            if let Some(content) = msg.get("content") {
                total = total.saturating_add(estimate_content_value(content));
            }
            if let Some(tool_calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tool_calls {
                    total = total.saturating_add(8);
                    if let Some(func) = tc.get("function") {
                        if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                            total = total.saturating_add(estimate_text_tokens(name));
                        }
                        if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                            total = total.saturating_add(estimate_text_tokens(args));
                        }
                    }
                }
            }
        }
    }

    // 3. OpenAI Responses API `input` (string or array of items)
    if let Some(input) = obj.get("input") {
        total = total.saturating_add(estimate_content_value(input));
    }

    // 4. Tools definitions (Anthropic & OpenAI)
    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        for tool in tools {
            total = total.saturating_add(estimate_tool_value(tool));
        }
    }

    total
}

/// Estimate total input tokens directly from a `CanonicalRequest`.
pub fn estimate_canonical_request_tokens(req: &CanonicalRequest) -> u64 {
    let mut total: u64 = 0;

    if let Some(sys) = &req.system {
        total = total.saturating_add(estimate_text_tokens(sys));
    }
    for part in &req.system_parts {
        total = total.saturating_add(estimate_content_part(part));
    }
    for msg in &req.messages {
        total = total.saturating_add(4);
        for part in &msg.content {
            total = total.saturating_add(estimate_content_part(part));
        }
    }
    for tool in &req.tools {
        total = total.saturating_add(8);
        total = total.saturating_add(estimate_text_tokens(&tool.name));
        if let Some(desc) = &tool.description {
            total = total.saturating_add(estimate_text_tokens(desc));
        }
        total = total.saturating_add(estimate_text_tokens(&tool.input_schema.to_string()));
    }

    total
}

fn estimate_content_part(part: &ContentPart) -> u64 {
    match part {
        ContentPart::Text { text, .. } => estimate_text_tokens(text),
        ContentPart::Thinking { text, .. } => estimate_text_tokens(text),
        ContentPart::ImageBase64 { data, .. } => estimate_image_tokens_from_base64(data),
        ContentPart::ImageUrl { url, detail } => {
            if detail.as_deref() == Some("low") {
                LOW_DETAIL_IMAGE_TOKENS
            } else if url.starts_with("data:") {
                estimate_image_tokens_from_base64(url)
            } else {
                DEFAULT_IMAGE_TOKENS
            }
        }
        ContentPart::ToolUse { name, input, .. } => {
            8 + estimate_text_tokens(name) + estimate_text_tokens(&input.to_string())
        }
        ContentPart::ToolResult { content, .. } => 6 + estimate_text_tokens(content),
        ContentPart::CacheControl { .. } => 0,
    }
}

fn estimate_content_value(val: &serde_json::Value) -> u64 {
    match val {
        serde_json::Value::String(s) => estimate_text_tokens(s),
        serde_json::Value::Array(items) => items.iter().map(estimate_block_value).sum(),
        serde_json::Value::Object(_) => estimate_block_value(val),
        _ => 0,
    }
}

fn estimate_block_value(block: &serde_json::Value) -> u64 {
    if let Some(s) = block.as_str() {
        return estimate_text_tokens(s);
    }

    let Some(obj) = block.as_object() else {
        return 0;
    };

    let block_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match block_type {
        "text" | "input_text" | "output_text" => obj
            .get("text")
            .and_then(|v| v.as_str())
            .map(estimate_text_tokens)
            .unwrap_or(0),
        "thinking" | "redacted_thinking" => obj
            .get("thinking")
            .or_else(|| obj.get("text"))
            .and_then(|v| v.as_str())
            .map(estimate_text_tokens)
            .unwrap_or(0),
        "image" => {
            // Anthropic image block: { type: "image", source: { type: "base64", data: "..." } }
            if let Some(source) = obj.get("source").and_then(|v| v.as_object())
                && source.get("type").and_then(|v| v.as_str()) == Some("base64")
                && let Some(data) = source.get("data").and_then(|v| v.as_str())
            {
                return estimate_image_tokens_from_base64(data);
            }
            DEFAULT_IMAGE_TOKENS
        }
        "image_url" | "input_image" => {
            // OpenAI image_url block: { type: "image_url", image_url: { url: "...", detail: "low" } }
            if let Some(iu) = obj.get("image_url") {
                if let Some(url_str) = iu.as_str() {
                    return if url_str.starts_with("data:") {
                        estimate_image_tokens_from_base64(url_str)
                    } else {
                        DEFAULT_IMAGE_TOKENS
                    };
                }
                if let Some(iu_obj) = iu.as_object() {
                    if iu_obj.get("detail").and_then(|v| v.as_str()) == Some("low") {
                        return LOW_DETAIL_IMAGE_TOKENS;
                    }
                    if let Some(url_str) = iu_obj.get("url").and_then(|v| v.as_str()) {
                        return if url_str.starts_with("data:") {
                            estimate_image_tokens_from_base64(url_str)
                        } else {
                            DEFAULT_IMAGE_TOKENS
                        };
                    }
                }
            }
            DEFAULT_IMAGE_TOKENS
        }
        "tool_use" | "function_call" => {
            let name_toks = obj
                .get("name")
                .and_then(|v| v.as_str())
                .map(estimate_text_tokens)
                .unwrap_or(0);
            let input_toks = obj
                .get("input")
                .or_else(|| obj.get("arguments"))
                .map(|v| {
                    if let Some(s) = v.as_str() {
                        estimate_text_tokens(s)
                    } else {
                        estimate_text_tokens(&v.to_string())
                    }
                })
                .unwrap_or(0);
            8 + name_toks + input_toks
        }
        "tool_result" | "function_call_output" => {
            let inner = obj
                .get("content")
                .or_else(|| obj.get("output"))
                .map(estimate_content_value)
                .unwrap_or(0);
            6 + inner
        }
        _ => {
            // Generic message/item wrapper (e.g. OpenAI Responses `{ role, content }`)
            if let Some(content) = obj.get("content") {
                4 + estimate_content_value(content)
            } else if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
                estimate_text_tokens(text)
            } else {
                0
            }
        }
    }
}

fn estimate_tool_value(tool: &serde_json::Value) -> u64 {
    let Some(obj) = tool.as_object() else {
        return 0;
    };

    let mut total: u64 = 10;

    // OpenAI style: { type: "function", function: { name, description, parameters } }
    if let Some(func) = obj.get("function").and_then(|v| v.as_object()) {
        if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
            total = total.saturating_add(estimate_text_tokens(name));
        }
        if let Some(desc) = func.get("description").and_then(|v| v.as_str()) {
            total = total.saturating_add(estimate_text_tokens(desc));
        }
        if let Some(params) = func.get("parameters") {
            total = total.saturating_add(estimate_text_tokens(&params.to_string()));
        }
        return total;
    }

    // Anthropic style: { name, description, input_schema }
    if let Some(name) = obj.get("name").and_then(|v| v.as_str()) {
        total = total.saturating_add(estimate_text_tokens(name));
    }
    if let Some(desc) = obj.get("description").and_then(|v| v.as_str()) {
        total = total.saturating_add(estimate_text_tokens(desc));
    }
    if let Some(schema) = obj.get("input_schema").or_else(|| obj.get("parameters")) {
        total = total.saturating_add(estimate_text_tokens(&schema.to_string()));
    }

    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_ascii_cjk_and_code() {
        assert_eq!(estimate_text_tokens(""), 0);

        let english = estimate_text_tokens("The quick brown fox jumps over the lazy dog");
        // 9 words * 1.15 = 10.35 -> 11
        assert_eq!(english, 11);

        let cjk = estimate_text_tokens("你好世界人工智能");
        // 8 CJK chars * 1.15 = 9.2 -> 10
        assert_eq!(cjk, 10);

        let mixed = estimate_text_tokens("Hello 世界! fn main() { return 42; }");
        assert!((10..=20).contains(&mixed), "mixed={mixed}");

        // Long minified blob should not under-count as 1 token
        let blob = "a".repeat(200);
        let blob_toks = estimate_text_tokens(&blob);
        assert!(blob_toks >= 40, "blob_toks={blob_toks}");
    }

    #[test]
    fn parses_png_jpeg_gif_webp_headers() {
        // Minimal valid PNG header: 1920 x 1080
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        assert_eq!(parse_image_dimensions(&png), Some((1920, 1080)));
        // 1920x1080 -> min side scaled to 768 => 1365x768 -> 3x2 tiles => 85 + 170*6 = 1105
        let png_b64 = format!("data:image/png;base64,{}", STANDARD.encode(&png));
        assert_eq!(estimate_image_tokens_from_base64(&png_b64), 1105);

        // Minimal valid JPEG with APP0 + SOF0: 512 x 512
        let jpeg: Vec<u8> = vec![
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x06, 0x4A, 0x46, 0x49, 0x46, // APP0 len=6
            0xFF, 0xC0, // SOF0
            0x00, 0x0B, // len=11
            0x08, // precision
            0x02, 0x00, // height = 512
            0x02, 0x00, // width = 512
            0x03, 0x01, 0x11, 0x00,
        ];
        assert_eq!(parse_image_dimensions(&jpeg), Some((512, 512)));
        // 512x512 -> 1x1 tile => 85 + 170 = 255
        let jpeg_b64 = STANDARD.encode(&jpeg);
        assert_eq!(estimate_image_tokens_from_base64(&jpeg_b64), 255);

        // Minimal GIF89a: 800 x 600
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&800u16.to_le_bytes());
        gif.extend_from_slice(&600u16.to_le_bytes());
        assert_eq!(parse_image_dimensions(&gif), Some((800, 600)));

        // Minimal WebP VP8X: 1024 x 1024
        let mut webp = Vec::new();
        webp.extend_from_slice(b"RIFF");
        webp.extend_from_slice(&22u32.to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(b"VP8X");
        webp.extend_from_slice(&10u32.to_le_bytes());
        webp.extend_from_slice(&[0u8; 4]); // flags
        let w_m1: u32 = 1023;
        let h_m1: u32 = 1023;
        webp.extend_from_slice(&w_m1.to_le_bytes()[..3]);
        webp.extend_from_slice(&h_m1.to_le_bytes()[..3]);
        assert_eq!(parse_image_dimensions(&webp), Some((1024, 1024)));

        // Invalid base64 falls back to 1024
        assert_eq!(
            estimate_image_tokens_from_base64("not-an-image!!!"),
            DEFAULT_IMAGE_TOKENS
        );
    }

    #[test]
    fn estimates_anthropic_and_openai_requests() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&512u32.to_be_bytes());
        png.extend_from_slice(&512u32.to_be_bytes());
        let png_b64 = STANDARD.encode(&png);

        let anthropic_req = serde_json::json!({
            "model": "claude-opus-4-6",
            "system": [{ "type": "text", "text": "You are a helpful coding assistant." }],
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "Describe this screenshot." },
                        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": png_b64 } }
                    ]
                }
            ],
            "tools": [
                {
                    "name": "read_file",
                    "description": "Read a file from disk",
                    "input_schema": { "type": "object", "properties": { "path": { "type": "string" } } }
                }
            ]
        });

        let anth_toks = estimate_request_tokens(&anthropic_req);
        // 255 (image) + system + user text + tool schema
        assert!(anth_toks > 270 && anth_toks < 400, "anth_toks={anth_toks}");

        let openai_req = serde_json::json!({
            "model": "gpt-4o",
            "messages": [
                { "role": "system", "content": "Be concise." },
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "What is in this low-res icon?" },
                        { "type": "image_url", "image_url": { "url": "https://example.com/a.png", "detail": "low" } }
                    ]
                }
            ]
        });

        let oai_toks = estimate_request_tokens(&openai_req);
        assert!(oai_toks > 95 && oai_toks < 160, "oai_toks={oai_toks}");

        // CanonicalRequest estimator check
        let canon = CanonicalRequest {
            model: "claude-opus-4-6".into(),
            system: Some("You are concise.".into()),
            messages: vec![crate::protocol::CanonicalMessage::user(
                "Explain ownership in Rust.",
            )],
            ..Default::default()
        };
        let canon_toks = estimate_canonical_request_tokens(&canon);
        assert!((10..=30).contains(&canon_toks), "canon_toks={canon_toks}");
    }
}
