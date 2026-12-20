//! `claude-code-router` (CCR) and `9router` compatibility bridges & request transformers.
//!
//! Includes:
//! - Anthropic reasoning block coalescing + bounded in-memory `ThinkingSignatureCache`
//! - Tool-result image hoisting for OpenAI / non-Anthropic upstreams
//! - 4-marker `cache_control` ephemeral prompt-cache anchoring
//! - `<CCR-SUBAGENT-MODEL>` / `<UR-SUBAGENT-MODEL>` tag extraction & cleanup
//! - System prompt prepend/append injection

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;
use regex::Regex;
use sha2::{Digest, Sha256};
use ur_core::{
    CacheControl, CanonicalMessage, CanonicalRequest, CanonicalRole, ContentPart, WireFormat,
};

const DEFAULT_SIGNATURE_CACHE_CAPACITY: usize = 4_096;
const MAX_ANTHROPIC_CACHE_BREAKPOINTS: usize = 4;

// ── Thinking Signature Cache ──────────────────────────────────────────────────

/// Thread-safe bounded in-memory cache mapping thinking text SHA-256 digests to cryptographic
/// thinking signatures (inspired by 9router's `claudeThinkingStore` & `thoughtSignatureStore`).
#[derive(Debug)]
pub struct ThinkingSignatureCache {
    max_entries: usize,
    inner: RwLock<SignatureCacheInner>,
}

#[derive(Debug, Default)]
struct SignatureCacheInner {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

impl Default for ThinkingSignatureCache {
    fn default() -> Self {
        Self::new(DEFAULT_SIGNATURE_CACHE_CAPACITY)
    }
}

impl ThinkingSignatureCache {
    /// Construct a new cache holding up to `max_entries` thinking signatures.
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            inner: RwLock::new(SignatureCacheInner::default()),
        }
    }

    /// Store a signature for the given thinking text.
    pub fn store(&self, thinking_text: &str, signature: &str) {
        let trimmed_text = thinking_text.trim();
        let trimmed_sig = signature.trim();
        if trimmed_text.is_empty() || trimmed_sig.is_empty() {
            return;
        }
        let key = digest_thinking(trimmed_text);
        let mut guard = self.inner.write();
        if !guard.map.contains_key(&key) {
            if guard.map.len() >= self.max_entries
                && let Some(oldest) = guard.order.pop_front()
            {
                guard.map.remove(&oldest);
            }
            guard.order.push_back(key.clone());
        }
        guard.map.insert(key, trimmed_sig.to_string());
    }

    /// Look up a previously cached thinking signature for the given thinking text.
    pub fn lookup(&self, thinking_text: &str) -> Option<String> {
        let trimmed = thinking_text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = digest_thinking(trimmed);
        self.inner.read().map.get(&key).cloned()
    }

    /// Number of cached entries.
    pub fn len(&self) -> usize {
        self.inner.read().map.len()
    }

    /// Returns `true` if the cache contains no entries.
    pub fn is_empty(&self) -> bool {
        self.inner.read().map.is_empty()
    }

    /// Remove all cached entries.
    pub fn clear(&self) {
        let mut guard = self.inner.write();
        guard.map.clear();
        guard.order.clear();
    }
}

fn digest_thinking(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

// ── Bridge Options & Report ───────────────────────────────────────────────────

/// Configuration controlling which compatibility bridges are applied to a `CanonicalRequest`.
#[derive(Debug, Clone)]
pub struct BridgeOptions {
    pub target_format: WireFormat,
    pub coalesce_reasoning: bool,
    pub signature_cache: Option<Arc<ThinkingSignatureCache>>,
    pub hoist_tool_result_images: bool,
    pub cache_control_anchoring: bool,
    pub extract_subagent_tag: bool,
    pub prepend_system: Option<String>,
    pub append_system: Option<String>,
}

impl BridgeOptions {
    /// Construct sensible default bridge options for a given target upstream `WireFormat`.
    pub fn for_target(target_format: WireFormat) -> Self {
        let is_anthropic = target_format == WireFormat::AnthropicMessages;
        Self {
            target_format,
            coalesce_reasoning: true,
            signature_cache: None,
            hoist_tool_result_images: !is_anthropic,
            cache_control_anchoring: is_anthropic,
            extract_subagent_tag: true,
            prepend_system: None,
            append_system: None,
        }
    }

    /// Attach a shared `ThinkingSignatureCache` for restoring Anthropic/Gemini signatures.
    pub fn with_signature_cache(mut self, cache: Arc<ThinkingSignatureCache>) -> Self {
        self.signature_cache = Some(cache);
        self
    }
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self::for_target(WireFormat::OpenAiChat)
    }
}

/// Summary of mutations performed by `apply_bridges`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeReport {
    pub subagent_model: Option<String>,
    pub hoisted_images: usize,
    pub coalesced_thinking_blocks: usize,
    pub restored_signatures: usize,
    pub cache_breakpoints_added: usize,
}

/// Apply all enabled CCR / 9router compatibility bridges to `req` in deterministic order.
pub fn apply_bridges(req: &mut CanonicalRequest, opts: &BridgeOptions) -> BridgeReport {
    let mut report = BridgeReport::default();

    if opts.extract_subagent_tag {
        report.subagent_model = extract_subagent_model(req);
    }

    if opts.prepend_system.is_some() || opts.append_system.is_some() {
        inject_system_prompt(
            req,
            opts.prepend_system.as_deref(),
            opts.append_system.as_deref(),
        );
    }

    if opts.coalesce_reasoning {
        let (merged, restored) = coalesce_anthropic_reasoning(req, opts.signature_cache.as_deref());
        report.coalesced_thinking_blocks = merged;
        report.restored_signatures = restored;
    }

    if opts.hoist_tool_result_images {
        report.hoisted_images = hoist_tool_result_images(req);
    }

    if opts.cache_control_anchoring {
        report.cache_breakpoints_added = anchor_cache_control(req);
    }

    report
}

// ── 1. Anthropic Reasoning Coalescing & Signature Restoration ─────────────────

/// Merge adjacent `ContentPart::Thinking` blocks inside each assistant message and store/restore
/// thinking signatures via `ThinkingSignatureCache`.
///
/// Returns `(blocks_merged, signatures_restored)`.
pub fn coalesce_anthropic_reasoning(
    req: &mut CanonicalRequest,
    cache: Option<&ThinkingSignatureCache>,
) -> (usize, usize) {
    let mut blocks_merged = 0usize;
    let mut signatures_restored = 0usize;

    for msg in &mut req.messages {
        if msg.role != CanonicalRole::Assistant {
            continue;
        }

        let mut merged_parts: Vec<ContentPart> = Vec::with_capacity(msg.content.len());
        for part in msg.content.drain(..) {
            match part {
                ContentPart::Thinking { text, signature } => {
                    if let Some(ContentPart::Thinking {
                        text: prev_text,
                        signature: prev_sig,
                    }) = merged_parts.last_mut()
                    {
                        if !text.is_empty() {
                            if !prev_text.is_empty() {
                                prev_text.push('\n');
                            }
                            prev_text.push_str(&text);
                        }
                        if prev_sig.is_none() && signature.is_some() {
                            *prev_sig = signature;
                        }
                        blocks_merged += 1;
                    } else {
                        merged_parts.push(ContentPart::Thinking { text, signature });
                    }
                }
                other => merged_parts.push(other),
            }
        }

        // Store present signatures or restore missing signatures from cache
        if let Some(sig_cache) = cache {
            for part in &mut merged_parts {
                if let ContentPart::Thinking { text, signature } = part {
                    match signature {
                        Some(sig) if !sig.is_empty() => {
                            sig_cache.store(text, sig);
                        }
                        _ => {
                            if let Some(found) = sig_cache.lookup(text) {
                                *signature = Some(found);
                                signatures_restored += 1;
                            }
                        }
                    }
                }
            }
        }

        msg.content = merged_parts;
    }

    (blocks_merged, signatures_restored)
}

// ── 2. Tool-Result Image Hoisting ─────────────────────────────────────────────

/// Move any `ImageBase64` / `ImageUrl` parts embedded inside `CanonicalRole::Tool` messages
/// into an adjacent `CanonicalRole::User` message placed after the contiguous run of `Tool`
/// messages (preserving OpenAI's strict requirement that all `role: "tool"` messages immediately
/// follow the assistant's `tool_calls`).
///
/// Returns the total number of hoisted image parts.
pub fn hoist_tool_result_images(req: &mut CanonicalRequest) -> usize {
    let mut hoisted_count = 0usize;
    let original = std::mem::take(&mut req.messages);
    let mut result: Vec<CanonicalMessage> = Vec::with_capacity(original.len());
    let mut pending_images: Vec<(String, ContentPart)> = Vec::new();

    for mut msg in original {
        if msg.role != CanonicalRole::Tool && !pending_images.is_empty() {
            if msg.role == CanonicalRole::User {
                let mut hoisted_parts = build_hoisted_parts(&pending_images);
                hoisted_parts.extend(msg.content);
                msg.content = hoisted_parts;
            } else {
                result.push(CanonicalMessage {
                    role: CanonicalRole::User,
                    content: build_hoisted_parts(&pending_images),
                    name: None,
                    tool_call_id: None,
                });
            }
            pending_images.clear();
        }

        if msg.role == CanonicalRole::Tool {
            let tool_id = msg
                .tool_call_id
                .clone()
                .or_else(|| {
                    msg.content.iter().find_map(|p| match p {
                        ContentPart::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                        _ => None,
                    })
                })
                .unwrap_or_default();

            let mut kept = Vec::with_capacity(msg.content.len());
            let mut extracted_any = false;

            for part in msg.content.drain(..) {
                match part {
                    ContentPart::ImageBase64 { .. } | ContentPart::ImageUrl { .. } => {
                        pending_images.push((tool_id.clone(), part));
                        hoisted_count += 1;
                        extracted_any = true;
                    }
                    other => kept.push(other),
                }
            }

            // Ensure the tool_result text is not empty once its image is moved out
            if extracted_any {
                for part in &mut kept {
                    if let ContentPart::ToolResult { content, .. } = part
                        && content.trim().is_empty()
                    {
                        *content = "[Image attached in following user message]".to_string();
                    }
                }
            }

            msg.content = kept;
        }

        result.push(msg);
    }

    if !pending_images.is_empty() {
        result.push(CanonicalMessage {
            role: CanonicalRole::User,
            content: build_hoisted_parts(&pending_images),
            name: None,
            tool_call_id: None,
        });
    }

    req.messages = result;
    hoisted_count
}

fn build_hoisted_parts(images: &[(String, ContentPart)]) -> Vec<ContentPart> {
    let mut parts = Vec::with_capacity(images.len() + 1);
    let ids: Vec<&str> = images
        .iter()
        .map(|(id, _)| id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let caption = if ids.is_empty() {
        "[Image(s) from preceding tool result]".to_string()
    } else {
        format!("[Image(s) from tool result(s): {}]", ids.join(", "))
    };
    parts.push(ContentPart::text(caption));
    for (_, img) in images {
        parts.push(img.clone());
    }
    parts
}

// ── 3. 4-Marker `cache_control` Anchoring ─────────────────────────────────────

/// Stamp up to 4 `CacheControl::ephemeral()` prompt-cache breakpoints on:
/// 1. System prompt (`system_parts` last text block)
/// 2. Last tool definition (`tools` last item)
/// 3. Earlier recent history turn (penultimate cacheable message)
/// 4. Latest history turn (last cacheable message)
///
/// Strictly respects Anthropic's maximum of 4 `cache_control` breakpoints per request.
/// Returns the number of newly added cache breakpoints.
pub fn anchor_cache_control(req: &mut CanonicalRequest) -> usize {
    let existing = count_cache_breakpoints(req);
    if existing >= MAX_ANTHROPIC_CACHE_BREAKPOINTS {
        return 0;
    }

    let mut remaining = MAX_ANTHROPIC_CACHE_BREAKPOINTS - existing;
    let mut added = 0usize;

    // 1. System prompt anchor
    if remaining > 0 {
        if let Some(sys) = req.system.take()
            && !sys.is_empty()
        {
            req.system_parts.insert(0, ContentPart::text(sys));
        }
        if let Some(last_sys_text) = req
            .system_parts
            .iter_mut()
            .rev()
            .find(|p| matches!(p, ContentPart::Text { text, .. } if !text.is_empty()))
            && let ContentPart::Text { cache_control, .. } = last_sys_text
            && cache_control.is_none()
        {
            *cache_control = Some(CacheControl::ephemeral());
            added += 1;
            remaining -= 1;
        }
    }

    // 2. Tools anchor (last tool definition)
    if remaining > 0
        && let Some(last_tool) = req.tools.last_mut()
        && last_tool.cache_control.is_none()
    {
        last_tool.cache_control = Some(CacheControl::ephemeral());
        added += 1;
        remaining -= 1;
    }

    // 3 & 4. Recent history anchors (latest and penultimate cacheable turns)
    if remaining > 0 && !req.messages.is_empty() {
        let mut candidate_indices: Vec<usize> = Vec::new();
        let len = req.messages.len();
        if len >= 3 {
            candidate_indices.push(len - 3);
        } else if len == 2 {
            candidate_indices.push(0);
        }
        candidate_indices.push(len - 1);

        for idx in candidate_indices {
            if remaining == 0 {
                break;
            }
            if stamp_message_cache_control(&mut req.messages[idx]) {
                added += 1;
                remaining -= 1;
            }
        }
    }

    added
}

fn count_cache_breakpoints(req: &CanonicalRequest) -> usize {
    let mut count = 0usize;

    for part in &req.system_parts {
        if has_part_cache_control(part) {
            count += 1;
        }
    }
    for tool in &req.tools {
        if tool.cache_control.is_some() {
            count += 1;
        }
    }
    for msg in &req.messages {
        for part in &msg.content {
            if has_part_cache_control(part) {
                count += 1;
            }
        }
    }

    count
}

fn has_part_cache_control(part: &ContentPart) -> bool {
    matches!(
        part,
        ContentPart::Text {
            cache_control: Some(_),
            ..
        } | ContentPart::CacheControl { .. }
    )
}

fn stamp_message_cache_control(msg: &mut CanonicalMessage) -> bool {
    if msg.content.iter().any(has_part_cache_control) {
        return false;
    }

    if msg.role == CanonicalRole::Tool {
        if !msg.content.is_empty() {
            msg.content.push(ContentPart::CacheControl {
                control: CacheControl::ephemeral(),
            });
            return true;
        }
        return false;
    }

    if let Some(ContentPart::Text { cache_control, .. }) = msg
        .content
        .iter_mut()
        .rev()
        .find(|p| matches!(p, ContentPart::Text { text, .. } if !text.is_empty()))
    {
        *cache_control = Some(CacheControl::ephemeral());
        return true;
    }

    false
}

// ── 4. Subagent Tag Extraction & Cleanup ──────────────────────────────────────

fn subagent_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?is)<(?:CCR|UR)-SUBAGENT-MODEL>\s*([^<]+?)\s*</(?:CCR|UR)-SUBAGENT-MODEL>")
            .expect("subagent tag regex must compile")
    })
}

/// Extract `<CCR-SUBAGENT-MODEL>provider,model</CCR-SUBAGENT-MODEL>` or
/// `<UR-SUBAGENT-MODEL>...</UR-SUBAGENT-MODEL>` from system prompt or first user message,
/// and cleanly strip the tag from the request.
pub fn extract_subagent_model(req: &mut CanonicalRequest) -> Option<String> {
    let re = subagent_tag_regex();
    let mut extracted: Option<String> = None;

    // 1. Check `req.system`
    if let Some(sys) = &mut req.system {
        if let Some(found) = strip_tag_in_place(sys, re)
            && extracted.is_none()
        {
            extracted = Some(found);
        }
        if sys.trim().is_empty() {
            req.system = None;
        }
    }

    // 2. Check `req.system_parts`
    for part in &mut req.system_parts {
        if let ContentPart::Text { text, .. } = part
            && let Some(found) = strip_tag_in_place(text, re)
            && extracted.is_none()
        {
            extracted = Some(found);
        }
    }
    req.system_parts.retain(|p| match p {
        ContentPart::Text { text, .. } => !text.trim().is_empty(),
        _ => true,
    });

    // 3. Check system/developer messages and the first user message
    let mut checked_first_user = false;
    for msg in &mut req.messages {
        let should_scan = match msg.role {
            CanonicalRole::System | CanonicalRole::Developer => true,
            CanonicalRole::User if !checked_first_user => {
                checked_first_user = true;
                true
            }
            _ => false,
        };
        if !should_scan {
            continue;
        }
        for part in &mut msg.content {
            if let ContentPart::Text { text, .. } = part
                && let Some(found) = strip_tag_in_place(text, re)
                && extracted.is_none()
            {
                extracted = Some(found);
            }
        }
    }

    extracted
}

fn strip_tag_in_place(text: &mut String, re: &Regex) -> Option<String> {
    let found = re
        .captures(text)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty());

    if found.is_some() {
        let cleaned = re.replace_all(text, "");
        // Collapse excessive surrounding blank lines introduced by tag removal
        let mut normalized = cleaned.trim().to_string();
        while normalized.contains("\n\n\n") {
            normalized = normalized.replace("\n\n\n", "\n\n");
        }
        *text = normalized;
    }

    found
}

// ── 5. System Prompt Injection ────────────────────────────────────────────────

/// Prepend and/or append custom system instructions to `req` without duplicating
/// across `req.system` and `req.system_parts`.
pub fn inject_system_prompt(
    req: &mut CanonicalRequest,
    prepend: Option<&str>,
    append: Option<&str>,
) {
    let prepend = prepend.map(str::trim).filter(|s| !s.is_empty());
    let append = append.map(str::trim).filter(|s| !s.is_empty());

    if prepend.is_none() && append.is_none() {
        return;
    }

    if !req.system_parts.is_empty() {
        if let Some(pre) = prepend {
            req.system_parts.insert(0, ContentPart::text(pre));
        }
        if let Some(app) = append {
            req.system_parts.push(ContentPart::text(app));
        }
        return;
    }

    let mut combined = String::new();
    if let Some(pre) = prepend {
        combined.push_str(pre);
    }
    if let Some(existing) = req
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(existing);
    }
    if let Some(app) = append {
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(app);
    }
    if !combined.is_empty() {
        req.system = Some(combined);
    }
}
