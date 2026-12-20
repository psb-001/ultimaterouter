//! Fail-open Token Savers & Context Compression (inspired by 9router, OmniRoute, and RTK).
//!
//! Reduces prompt token consumption across 6 selectable `TokenSaverMode` strategies without
//! ever breaking tool-call/tool-result pairing or corrupting UTF-8 boundaries.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use ur_core::{
    CanonicalMessage, CanonicalRequest, CanonicalRole, ContentPart, TokenSaverMode,
    estimate_canonical_request_tokens,
};

use crate::bridges::inject_system_prompt;

const CAVEMAN_GUIDANCE: &str = "Respond concisely and directly. Omit filler, pleasantries, and unnecessary repetition while preserving full technical accuracy.";
const CAVEMAN_TOOL_CHAR_LIMIT: usize = 1_600;
const CAVEMAN_HEAD_CHARS: usize = 800;
const CAVEMAN_TAIL_CHARS: usize = 500;
const AGGRESSIVE_TOOL_CHAR_LIMIT: usize = 3_000;
const AGGRESSIVE_HEAD_CHARS: usize = 1_400;
const AGGRESSIVE_TAIL_CHARS: usize = 1_000;
const DEFAULT_RECENT_TURNS_TO_KEEP: usize = 4;

/// Telemetry returned by `compress_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompressionStats {
    pub mode: TokenSaverMode,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub tokens_saved: u64,
    pub savings_pct: f64,
    pub messages_removed: usize,
    pub tool_outputs_trimmed: usize,
    pub modified: bool,
}

/// Apply fail-open token-saving compression to `req` according to `mode`.
pub fn compress_request(req: &mut CanonicalRequest, mode: TokenSaverMode) -> CompressionStats {
    let tokens_before = estimate_canonical_request_tokens(req);

    if mode == TokenSaverMode::Off {
        return CompressionStats {
            mode,
            tokens_before,
            tokens_after: tokens_before,
            tokens_saved: 0,
            savings_pct: 0.0,
            messages_removed: 0,
            tool_outputs_trimmed: 0,
            modified: false,
        };
    }

    let mut modified = false;
    let mut messages_removed = 0usize;
    let mut tool_outputs_trimmed = 0usize;

    match mode {
        TokenSaverMode::Off => {}
        TokenSaverMode::Lite => {
            if apply_lite_normalization(req) {
                modified = true;
            }
        }
        TokenSaverMode::Rtk => {
            if apply_lite_normalization(req) {
                modified = true;
            }
            let rtk_trimmed = apply_rtk_tool_cleanup(req);
            if rtk_trimmed > 0 {
                tool_outputs_trimmed += rtk_trimmed;
                modified = true;
            }
        }
        TokenSaverMode::Caveman => {
            if apply_lite_normalization(req) {
                modified = true;
            }
            if ensure_caveman_guidance(req) {
                modified = true;
            }
            let truncated = truncate_tool_results(
                req,
                CAVEMAN_TOOL_CHAR_LIMIT,
                CAVEMAN_HEAD_CHARS,
                CAVEMAN_TAIL_CHARS,
            );
            if truncated > 0 {
                tool_outputs_trimmed += truncated;
                modified = true;
            }
        }
        TokenSaverMode::CcrTrim => {
            let removed = apply_ccr_middle_trim(req, DEFAULT_RECENT_TURNS_TO_KEEP);
            if removed > 0 {
                messages_removed += removed;
                modified = true;
            }
        }
        TokenSaverMode::Aggressive => {
            if apply_lite_normalization(req) {
                modified = true;
            }
            let rtk_trimmed = apply_rtk_tool_cleanup(req);
            if rtk_trimmed > 0 {
                tool_outputs_trimmed += rtk_trimmed;
                modified = true;
            }
            let truncated = truncate_tool_results(
                req,
                AGGRESSIVE_TOOL_CHAR_LIMIT,
                AGGRESSIVE_HEAD_CHARS,
                AGGRESSIVE_TAIL_CHARS,
            );
            if truncated > 0 {
                tool_outputs_trimmed += truncated;
                modified = true;
            }
            let removed = apply_ccr_middle_trim(req, DEFAULT_RECENT_TURNS_TO_KEEP);
            if removed > 0 {
                messages_removed += removed;
                modified = true;
            }
        }
    }

    let tokens_after = estimate_canonical_request_tokens(req);
    let tokens_saved = tokens_before.saturating_sub(tokens_after);
    let savings_pct = if tokens_before > 0 {
        (tokens_saved as f64 / tokens_before as f64) * 100.0
    } else {
        0.0
    };

    CompressionStats {
        mode,
        tokens_before,
        tokens_after,
        tokens_saved,
        savings_pct,
        messages_removed,
        tool_outputs_trimmed,
        modified,
    }
}

// ── Mode: Lite (whitespace normalization + system dedup) ──────────────────────

fn apply_lite_normalization(req: &mut CanonicalRequest) -> bool {
    let mut changed = false;
    let mut seen_system_paragraphs: HashSet<String> = HashSet::new();

    if let Some(sys) = &mut req.system {
        let cleaned = dedup_paragraphs(&normalize_whitespace(sys), &mut seen_system_paragraphs);
        if cleaned != *sys {
            *sys = cleaned;
            changed = true;
        }
    }

    if !req.system_parts.is_empty() {
        for part in &mut req.system_parts {
            if let ContentPart::Text { text, .. } = part {
                let cleaned =
                    dedup_paragraphs(&normalize_whitespace(text), &mut seen_system_paragraphs);
                if cleaned != *text {
                    *text = cleaned;
                    changed = true;
                }
            }
        }
        let before_len = req.system_parts.len();
        req.system_parts.retain(|p| match p {
            ContentPart::Text { text, .. } => !text.is_empty(),
            _ => true,
        });
        if req.system_parts.len() != before_len {
            changed = true;
        }
    }

    for msg in &mut req.messages {
        let is_system = msg.role == CanonicalRole::System;
        for part in &mut msg.content {
            match part {
                ContentPart::Text { text, .. } => {
                    let norm = normalize_whitespace(text);
                    let final_text = if is_system {
                        dedup_paragraphs(&norm, &mut seen_system_paragraphs)
                    } else {
                        norm
                    };
                    if final_text != *text {
                        *text = final_text;
                        changed = true;
                    }
                }
                ContentPart::ToolResult { content, .. } => {
                    let norm = normalize_whitespace(content);
                    if norm != *content {
                        *content = norm;
                        changed = true;
                    }
                }
                _ => {}
            }
        }
    }

    changed
}

fn normalize_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut consecutive_blank_lines = 0usize;

    for (idx, raw_line) in input.split('\n').enumerate() {
        let line = raw_line.trim_end();
        if line.is_empty() {
            consecutive_blank_lines += 1;
            if consecutive_blank_lines <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            consecutive_blank_lines = 0;
            if idx > 0 && !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
    }

    out.trim_matches('\n').to_string()
}

fn dedup_paragraphs(input: &str, seen: &mut HashSet<String>) -> String {
    let mut kept = Vec::new();
    for para in input.split("\n\n") {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            kept.push(trimmed);
        }
    }
    kept.join("\n\n")
}

// ── Mode: RTK (ANSI stripping + build/git/test boilerplate compression) ───────

fn ansi_escape_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\x1b(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))")
            .expect("ANSI escape regex must compile")
    })
}

fn long_separator_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:={16,}|-{16,}|_{16,}|~{16,}|\*{16,}|#{16,})")
            .expect("separator regex must compile")
    })
}

fn apply_rtk_tool_cleanup(req: &mut CanonicalRequest) -> usize {
    let mut trimmed_count = 0usize;

    for msg in &mut req.messages {
        for part in &mut msg.content {
            if let ContentPart::ToolResult { content, .. } = part {
                let cleaned = clean_rtk_tool_output(content);
                if cleaned.len() < content.len() {
                    *content = cleaned;
                    trimmed_count += 1;
                }
            }
        }
    }

    trimmed_count
}

fn clean_rtk_tool_output(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }

    // 1. Strip ANSI CSI / OSC escape codes
    let no_ansi = ansi_escape_regex().replace_all(raw, "");

    // 2. Resolve carriage-return progress spinner overwrites per line
    let mut lines: Vec<String> = Vec::new();
    for raw_line in no_ansi.split('\n') {
        let resolved = if raw_line.contains('\r') {
            raw_line
                .rsplit('\r')
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        } else {
            raw_line
        };
        let compacted = long_separator_regex().replace_all(
            resolved.trim_end(),
            |caps: &regex::Captures<'_>| {
                let ch = caps
                    .get(0)
                    .and_then(|m| m.as_str().chars().next())
                    .unwrap_or('-');
                std::iter::repeat_n(ch, 8).collect::<String>()
            },
        );
        lines.push(compacted.into_owned());
    }

    // 3. Collapse repetitive build/download lines and long passing test runs while preserving errors
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut build_noise_run: Vec<String> = Vec::new();
    let mut pass_test_run: Vec<String> = Vec::new();

    let flush_build = |run: &mut Vec<String>, dest: &mut Vec<String>| {
        if run.len() >= 3 {
            dest.push(format!(
                "[... {} build/install lines omitted ...]",
                run.len()
            ));
        } else {
            dest.append(run);
        }
        run.clear();
    };

    let flush_passes = |run: &mut Vec<String>, dest: &mut Vec<String>| {
        if run.len() >= 6 {
            dest.push(run[0].clone());
            dest.push(format!("[... {} passing tests omitted ...]", run.len() - 2));
            if let Some(last) = run.last() {
                dest.push(last.clone());
            }
        } else {
            dest.append(run);
        }
        run.clear();
    };

    for line in lines {
        let trimmed = line.trim();
        if is_build_boilerplate_line(trimmed) {
            flush_passes(&mut pass_test_run, &mut out);
            build_noise_run.push(line);
        } else if is_passing_test_line(trimmed) {
            flush_build(&mut build_noise_run, &mut out);
            pass_test_run.push(line);
        } else {
            flush_build(&mut build_noise_run, &mut out);
            flush_passes(&mut pass_test_run, &mut out);
            out.push(line);
        }
    }

    flush_build(&mut build_noise_run, &mut out);
    flush_passes(&mut pass_test_run, &mut out);

    normalize_whitespace(&out.join("\n"))
}

fn is_build_boilerplate_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("error") || lower.contains("warning") || lower.contains("failed") {
        return false;
    }
    trimmed.starts_with("Compiling ")
        || trimmed.starts_with("Downloading ")
        || trimmed.starts_with("Downloaded ")
        || trimmed.starts_with("Fetching ")
        || trimmed.starts_with("Updating crates.io")
        || trimmed.starts_with("Fresh ")
        || trimmed.starts_with("Checking ")
        || trimmed.starts_with("Blocking waiting for file lock")
        || trimmed.starts_with("npm http fetch")
        || trimmed.starts_with("remote: Counting objects:")
        || trimmed.starts_with("remote: Compressing objects:")
        || trimmed.starts_with("Receiving objects:")
        || trimmed.starts_with("Resolving deltas:")
}

fn is_passing_test_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("fail") || lower.contains("error") || lower.contains("panic") {
        return false;
    }
    (trimmed.starts_with("test ") && trimmed.ends_with("... ok"))
        || trimmed.starts_with("✓ ")
        || trimmed.starts_with("✔ ")
        || trimmed.starts_with("PASS ")
        || (trimmed.starts_with("ok ") && trimmed.contains("ms"))
}

// ── Mode: Caveman (concise guidance + head/tail tool truncation) ──────────────

fn ensure_caveman_guidance(req: &mut CanonicalRequest) -> bool {
    if let Some(sys) = req.combined_system_text()
        && sys.contains(CAVEMAN_GUIDANCE)
    {
        return false;
    }
    inject_system_prompt(req, None, Some(CAVEMAN_GUIDANCE));
    true
}

fn truncate_tool_results(
    req: &mut CanonicalRequest,
    max_chars: usize,
    head_chars: usize,
    tail_chars: usize,
) -> usize {
    let mut count = 0usize;
    for msg in &mut req.messages {
        for part in &mut msg.content {
            if let ContentPart::ToolResult { content, .. } = part {
                let char_len = content.chars().count();
                if char_len > max_chars && head_chars + tail_chars < char_len {
                    let head_byte = nth_char_byte_idx(content, head_chars);
                    let tail_byte = nth_char_byte_idx(content, char_len - tail_chars);
                    let omitted = char_len - head_chars - tail_chars;
                    let head = &content[..head_byte];
                    let tail = &content[tail_byte..];
                    *content = format!("{head}\n[... truncated {omitted} chars ...]\n{tail}");
                    count += 1;
                }
            }
        }
    }
    count
}

fn nth_char_byte_idx(s: &str, n: usize) -> usize {
    s.char_indices()
        .nth(n)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}

// ── Mode: CCR Trim (80% middle-history trim preserving atomic tool turns) ─────

/// Partition `messages` into atomic groups so `Assistant(ToolUse)` + immediately-following
/// `Tool(ToolResult)` messages are never split apart, then drop ~80% of middle groups while
/// preserving system/developer messages, the first user turn, and the latest `keep_recent` groups.
fn apply_ccr_middle_trim(req: &mut CanonicalRequest, keep_recent: usize) -> usize {
    let original_len = req.messages.len();
    if original_len <= keep_recent + 2 {
        return 0;
    }

    let groups = group_atomic_turns(std::mem::take(&mut req.messages));
    if groups.len() <= keep_recent + 2 {
        req.messages = groups.into_iter().flatten().collect();
        return 0;
    }

    // Find the first user turn index (to always preserve the initial user intent)
    let first_user_group = groups
        .iter()
        .position(|g| g.first().is_some_and(|m| m.role == CanonicalRole::User))
        .unwrap_or(0);

    let head_end = (first_user_group + 1).min(groups.len());
    let tail_start = groups.len().saturating_sub(keep_recent).max(head_end);

    if tail_start <= head_end + 1 {
        req.messages = groups.into_iter().flatten().collect();
        return 0;
    }

    let middle_count = tail_start - head_end;
    let to_drop = ((middle_count as f64) * 0.80).ceil() as usize;
    let to_drop = to_drop.min(middle_count);
    let kept_middle = middle_count - to_drop;

    let mut new_messages: Vec<CanonicalMessage> = Vec::with_capacity(original_len);
    let mut removed_msgs = 0usize;

    // 1. Head (system/developer + first user turn)
    for g in &groups[..head_end] {
        new_messages.extend(g.iter().cloned());
    }

    // 2. Count dropped middle messages, preserving any System/Developer messages inside the middle
    let drop_end = head_end + to_drop;
    for g in &groups[head_end..drop_end] {
        for msg in g {
            if matches!(msg.role, CanonicalRole::System | CanonicalRole::Developer) {
                new_messages.push(msg.clone());
            } else {
                removed_msgs += 1;
            }
        }
    }

    if removed_msgs > 0 {
        new_messages.push(CanonicalMessage::user(format!(
            "[Context trimmed: {removed_msgs} earlier messages omitted]"
        )));
    }

    // 3. Remaining middle (if any)
    if kept_middle > 0 {
        for g in &groups[drop_end..tail_start] {
            new_messages.extend(g.iter().cloned());
        }
    }

    // 4. Tail (latest N turns)
    for g in &groups[tail_start..] {
        new_messages.extend(g.iter().cloned());
    }

    req.messages = new_messages;
    removed_msgs
}

fn group_atomic_turns(messages: Vec<CanonicalMessage>) -> Vec<Vec<CanonicalMessage>> {
    let mut groups: Vec<Vec<CanonicalMessage>> = Vec::new();
    let mut iter = messages.into_iter().peekable();

    while let Some(msg) = iter.next() {
        let has_tool_use = msg.role == CanonicalRole::Assistant
            && msg
                .content
                .iter()
                .any(|p| matches!(p, ContentPart::ToolUse { .. }));

        if has_tool_use {
            let mut group = vec![msg];
            while iter.peek().is_some_and(|m| m.role == CanonicalRole::Tool) {
                if let Some(tool_msg) = iter.next() {
                    group.push(tool_msg);
                }
            }
            groups.push(group);
        } else {
            groups.push(vec![msg]);
        }
    }

    groups
}
