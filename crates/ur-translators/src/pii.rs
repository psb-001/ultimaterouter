//! Opt-in PII Redaction Vault & Reversible Detokenizer (inspired by OmniRoute).
//!
//! Detects sensitive values (API keys/secrets, emails, SSNs, Luhn-valid credit cards,
//! and RFC 1918 private IPv4 addresses), replaces them with deterministic session tokens
//! (`<PII_SECRET_1>`, `<PII_EMAIL_1>`, `<PII_SSN_1>`, `<PII_CC_1>`, `<PII_IP_1>`),
//! and reversibly restores them in non-streaming responses and split streaming chunks.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::RwLock;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ur_core::{CanonicalRequest, CanonicalResponse, ContentPart};

/// Configuration toggling individual PII redaction detectors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiConfig {
    pub redact_secrets: bool,
    pub redact_emails: bool,
    pub redact_ssns: bool,
    pub redact_credit_cards: bool,
    pub redact_private_ips: bool,
}

impl Default for PiiConfig {
    fn default() -> Self {
        Self {
            redact_secrets: true,
            redact_emails: true,
            redact_ssns: true,
            redact_credit_cards: true,
            redact_private_ips: true,
        }
    }
}

/// Summary statistics for a `redact_request` pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiRedactionStats {
    pub total_replacements: usize,
    pub unique_entries: usize,
}

#[derive(Debug, Default)]
struct VaultState {
    forward: HashMap<String, String>,
    reverse: HashMap<String, String>,
    counters: HashMap<&'static str, usize>,
}

impl VaultState {
    fn intern(&mut self, category: &'static str, original: &str) -> String {
        if let Some(existing) = self.forward.get(original) {
            return existing.clone();
        }
        let next = self.counters.entry(category).or_insert(0);
        *next += 1;
        let token = format!("<PII_{category}_{next}>");
        self.forward.insert(original.to_string(), token.clone());
        self.reverse.insert(token.clone(), original.to_string());
        token
    }
}

/// Thread-safe per-session PII redaction vault and reversible detokenizer.
#[derive(Debug)]
pub struct PiiVault {
    config: PiiConfig,
    state: RwLock<VaultState>,
}

impl Default for PiiVault {
    fn default() -> Self {
        Self::new()
    }
}

impl PiiVault {
    /// Create a new PII vault with all built-in detectors enabled.
    pub fn new() -> Self {
        Self::with_config(PiiConfig::default())
    }

    /// Create a new PII vault with explicit category toggles.
    pub fn with_config(config: PiiConfig) -> Self {
        Self {
            config,
            state: RwLock::new(VaultState::default()),
        }
    }

    /// Number of unique sensitive values currently stored in the session vault.
    pub fn entry_count(&self) -> usize {
        self.state.read().forward.len()
    }

    /// Redact all configured PII & secret categories in `input`, returning deterministic tokens.
    pub fn redact_text(&self, input: &str) -> String {
        let (out, _) = self.redact_text_counted(input);
        out
    }

    /// Redact all configured PII & secret categories in `req` in place.
    pub fn redact_request(&self, req: &mut CanonicalRequest) -> PiiRedactionStats {
        let mut total_replacements = 0usize;

        if let Some(sys) = &mut req.system {
            let (redacted, count) = self.redact_text_counted(sys);
            *sys = redacted;
            total_replacements += count;
        }

        for part in &mut req.system_parts {
            total_replacements += self.redact_content_part(part);
        }

        for msg in &mut req.messages {
            for part in &mut msg.content {
                total_replacements += self.redact_content_part(part);
            }
        }

        PiiRedactionStats {
            total_replacements,
            unique_entries: self.entry_count(),
        }
    }

    /// Restore all session PII tokens (`<PII_..._N>`) in `input` back to their original values.
    pub fn detokenize(&self, input: &str) -> String {
        if !input.contains("<PII_") {
            return input.to_string();
        }
        let guard = self.state.read();
        if guard.reverse.is_empty() {
            return input.to_string();
        }
        token_regex()
            .replace_all(input, |caps: &Captures<'_>| {
                let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                guard
                    .reverse
                    .get(full)
                    .cloned()
                    .unwrap_or_else(|| full.to_string())
            })
            .into_owned()
    }

    /// Restore all session PII tokens across a non-streaming `CanonicalResponse`.
    pub fn detokenize_response(&self, resp: &mut CanonicalResponse) {
        if self.entry_count() == 0 {
            return;
        }
        for part in &mut resp.content {
            match part {
                ContentPart::Text { text, .. } => {
                    *text = self.detokenize(text);
                }
                ContentPart::Thinking { text, .. } => {
                    *text = self.detokenize(text);
                }
                ContentPart::ToolUse { input, .. } => {
                    self.detokenize_json_value(input);
                }
                ContentPart::ToolResult { content, .. } => {
                    *content = self.detokenize(content);
                }
                _ => {}
            }
        }
    }

    /// Streaming-safe detokenizer that handles PII tokens split across arbitrary SSE chunk boundaries.
    ///
    /// Pass a caller-owned `pending: &mut String` buffer across chunks and call
    /// `flush_stream_detokenizer(&mut pending)` once the stream finishes.
    pub fn detokenize_stream_chunk(&self, pending: &mut String, chunk: &str) -> String {
        if self.entry_count() == 0 && pending.is_empty() {
            return chunk.to_string();
        }

        let combined = if pending.is_empty() {
            chunk.to_string()
        } else {
            let mut s = std::mem::take(pending);
            s.push_str(chunk);
            s
        };

        let resolved = self.detokenize(&combined);

        // Hold back any incomplete `<PII_...` tail until the closing `>` arrives in a later chunk
        if let Some(last_lt) = resolved.rfind('<') {
            let tail = &resolved[last_lt..];
            if !tail.contains('>') && is_possible_pii_token_prefix(tail) {
                pending.push_str(tail);
                return resolved[..last_lt].to_string();
            }
        }

        resolved
    }

    /// Flush any buffered tail held by `detokenize_stream_chunk` at end-of-stream.
    pub fn flush_stream_detokenizer(&self, pending: &mut String) -> String {
        if pending.is_empty() {
            return String::new();
        }
        let leftover = std::mem::take(pending);
        self.detokenize(&leftover)
    }

    // ── Internal Redaction Pipeline ───────────────────────────────────────────

    fn redact_text_counted(&self, input: &str) -> (String, usize) {
        if input.is_empty() {
            return (String::new(), 0);
        }

        let mut current = input.to_string();
        let mut count = 0usize;

        // 1. API keys & secrets first (so keys aren't partially caught by other patterns)
        if self.config.redact_secrets {
            let mut guard = self.state.write();
            let replaced = secret_regex().replace_all(&current, |caps: &Captures<'_>| {
                let m = caps.get(0).map(|x| x.as_str()).unwrap_or("");
                count += 1;
                guard.intern("SECRET", m)
            });
            current = replaced.into_owned();
        }

        // 2. Email addresses
        if self.config.redact_emails {
            let mut guard = self.state.write();
            let replaced = email_regex().replace_all(&current, |caps: &Captures<'_>| {
                let m = caps.get(0).map(|x| x.as_str()).unwrap_or("");
                count += 1;
                guard.intern("EMAIL", m)
            });
            current = replaced.into_owned();
        }

        // 3. US SSNs (validated area/group/serial)
        if self.config.redact_ssns {
            let mut guard = self.state.write();
            let replaced = ssn_regex().replace_all(&current, |caps: &Captures<'_>| {
                let m = caps.get(0).map(|x| x.as_str()).unwrap_or("");
                if is_valid_ssn(m) {
                    count += 1;
                    guard.intern("SSN", m)
                } else {
                    m.to_string()
                }
            });
            current = replaced.into_owned();
        }

        // 4. Credit cards (Luhn-validated 13..=19 digits)
        if self.config.redact_credit_cards {
            let mut guard = self.state.write();
            let replaced = cc_regex().replace_all(&current, |caps: &Captures<'_>| {
                let m = caps.get(0).map(|x| x.as_str()).unwrap_or("");
                if is_valid_credit_card(m) {
                    count += 1;
                    guard.intern("CC", m)
                } else {
                    m.to_string()
                }
            });
            current = replaced.into_owned();
        }

        // 5. Private RFC 1918 IPv4 addresses
        if self.config.redact_private_ips {
            let mut guard = self.state.write();
            let replaced = private_ip_regex().replace_all(&current, |caps: &Captures<'_>| {
                let m = caps.get(0).map(|x| x.as_str()).unwrap_or("");
                if is_valid_private_ipv4(m) {
                    count += 1;
                    guard.intern("IP", m)
                } else {
                    m.to_string()
                }
            });
            current = replaced.into_owned();
        }

        (current, count)
    }

    fn redact_content_part(&self, part: &mut ContentPart) -> usize {
        match part {
            ContentPart::Text { text, .. } => {
                let (r, c) = self.redact_text_counted(text);
                *text = r;
                c
            }
            ContentPart::Thinking { text, .. } => {
                let (r, c) = self.redact_text_counted(text);
                *text = r;
                c
            }
            ContentPart::ToolResult { content, .. } => {
                let (r, c) = self.redact_text_counted(content);
                *content = r;
                c
            }
            ContentPart::ToolUse { input, .. } => self.redact_json_value(input),
            _ => 0,
        }
    }

    fn redact_json_value(&self, val: &mut Value) -> usize {
        match val {
            Value::String(s) => {
                let (r, c) = self.redact_text_counted(s);
                *s = r;
                c
            }
            Value::Array(items) => items.iter_mut().map(|v| self.redact_json_value(v)).sum(),
            Value::Object(map) => map.values_mut().map(|v| self.redact_json_value(v)).sum(),
            _ => 0,
        }
    }

    fn detokenize_json_value(&self, val: &mut Value) {
        match val {
            Value::String(s) => {
                *s = self.detokenize(s);
            }
            Value::Array(items) => {
                for item in items {
                    self.detokenize_json_value(item);
                }
            }
            Value::Object(map) => {
                for v in map.values_mut() {
                    self.detokenize_json_value(v);
                }
            }
            _ => {}
        }
    }
}

// ── Compiled Regexes & Validators ─────────────────────────────────────────────

fn secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?x)
            \b(?:
                sk-(?:ant|proj|live|test|or-v1)-[A-Za-z0-9_-]{16,}
                | sk-[A-Za-z0-9_-]{20,}
                | (?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}
                | github_pat_[A-Za-z0-9_]{30,}
                | AKIA[0-9A-Z]{16}
                | AIza[0-9A-Za-z_-]{35}
                | xox[baprs]-[0-9A-Za-z-]{10,}
                | (?:hf|gsk)_[A-Za-z0-9]{20,}
                | xai-[A-Za-z0-9]{20,}
            )\b
            ",
        )
        .expect("secret regex must compile")
    })
}

fn email_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
            .expect("email regex must compile")
    })
}

fn ssn_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").expect("SSN regex must compile"))
}

fn cc_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b(?:\d[ -]?){12,18}\d\b").expect("credit card regex must compile")
    })
}

fn private_ip_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3})\b",
        )
        .expect("private IP regex must compile")
    })
}

fn token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"<PII_(?:SECRET|EMAIL|SSN|CC|IP)_\d+>").expect("PII token regex must compile")
    })
}

fn is_valid_ssn(s: &str) -> bool {
    let mut parts = s.split('-');
    let (Some(a), Some(g), Some(ser)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(area), Ok(group), Ok(serial)) =
        (a.parse::<u16>(), g.parse::<u16>(), ser.parse::<u16>())
    else {
        return false;
    };
    area != 0 && area != 666 && area < 900 && group != 0 && serial != 0
}

fn is_valid_credit_card(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    // Reject trivial all-identical digit runs like 0000-0000-0000-0000
    if digits.iter().all(|&d| d == digits[0]) {
        return false;
    }
    // Luhn checksum
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        let mut val = d;
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn is_valid_private_ipv4(s: &str) -> bool {
    let octets: Vec<u16> = s.split('.').filter_map(|o| o.parse::<u16>().ok()).collect();
    if octets.len() != 4 || octets.iter().any(|&o| o > 255) {
        return false;
    }
    matches!(
        (octets[0], octets[1]),
        (10, _) | (172, 16..=31) | (192, 168)
    )
}

fn is_possible_pii_token_prefix(tail: &str) -> bool {
    if tail.len() > 28 {
        return false;
    }
    const PREFIX: &str = "<PII_";
    if tail.len() <= PREFIX.len() {
        return PREFIX.starts_with(tail);
    }
    if let Some(rest) = tail.strip_prefix(PREFIX) {
        rest.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    } else {
        false
    }
}
