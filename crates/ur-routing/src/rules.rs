//! Composable Claude Code Router v3 `Router.rules[]` evaluator, safe sandboxed
//! script expression engine, `RewriteOp` applicator, and legacy `CUSTOM_ROUTER_PATH`
//! Node.js router bridge.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use ur_core::{
    CanonicalRequest, RewriteOp, RoutingRule, RuleCondition, RuleMatchKind, RuleOperator,
    ThinkingConfig,
};

/// Default timeout for external `CUSTOM_ROUTER_PATH` Node.js router scripts (1500ms).
pub const DEFAULT_CUSTOM_ROUTER_TIMEOUT_MS: u64 = 1_500;

/// Maximum length of a script expression allowed by the sandboxed evaluator.
const MAX_SCRIPT_LEN: usize = 4_096;

/// Maximum token count produced by the script lexer.
const MAX_SCRIPT_TOKENS: usize = 512;

/// Maximum AST recursion depth.
const MAX_AST_DEPTH: usize = 32;

/// Maximum evaluation steps per script execution.
const MAX_EVAL_STEPS: usize = 512;

/// Maximum compiled regex NFA size (bytes) to protect against ReDoS.
const MAX_REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Request context evaluated by declarative rules, sandboxed scripts, and custom JS routers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RouteContext {
    pub model: String,
    pub scenario: String,
    pub estimated_tokens: u64,
    pub system: String,
    pub prompt: String,
    pub last_message: String,
    pub has_images: bool,
    pub has_tools: bool,
    pub has_thinking: bool,
    pub is_web_search: bool,
    pub is_background: bool,
    pub tool_count: usize,
    pub message_count: usize,
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub client_format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

/// Alias for [`RouteContext`].
pub type RuleContext = RouteContext;

impl RouteContext {
    /// Lookup an HTTP header case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        let needle = name.trim();
        if let Some(v) = self.headers.get(needle) {
            return Some(v.as_str());
        }
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(needle))
            .map(|(_, v)| v.as_str())
    }

    /// Resolve a field path (such as `"tokens"`, `"model"`, `"has_tools"`, or `"header.x-tier"`)
    /// into a dynamically typed [`FieldValue`].
    pub fn resolve_field(&self, field: &str) -> FieldValue {
        let trimmed = field.trim();

        if let Some(hdr_name) = trimmed
            .strip_prefix("header.")
            .or_else(|| trimmed.strip_prefix("headers."))
        {
            return match self.header(hdr_name) {
                Some(v) => FieldValue::Str(v.to_string()),
                None => FieldValue::Null,
            };
        }

        match trimmed {
            "model" => FieldValue::Str(self.model.clone()),
            "scenario" => FieldValue::Str(self.scenario.clone()),
            "tokens" | "estimated_tokens" | "estimatedTokens" => {
                FieldValue::Num(self.estimated_tokens as f64)
            }
            "system" | "system_preview" | "systemPreview" => FieldValue::Str(self.system.clone()),
            "prompt" | "prompt_preview" | "promptPreview" => FieldValue::Str(self.prompt.clone()),
            "last_message" | "lastMessage" => {
                if !self.last_message.is_empty() {
                    FieldValue::Str(self.last_message.clone())
                } else {
                    FieldValue::Str(self.prompt.clone())
                }
            }
            "has_images" | "hasImages" => FieldValue::Bool(self.has_images),
            "has_tools" | "hasTools" => FieldValue::Bool(self.has_tools),
            "has_thinking" | "hasThinking" => FieldValue::Bool(self.has_thinking),
            "is_web_search" | "isWebSearch" => FieldValue::Bool(self.is_web_search),
            "is_background" | "isBackground" => FieldValue::Bool(self.is_background),
            "tool_count" | "toolCount" => FieldValue::Num(self.tool_count as f64),
            "message_count" | "messageCount" => FieldValue::Num(self.message_count as f64),
            "stream" => FieldValue::Bool(self.stream),
            "profile" | "profile_name" | "profileName" => {
                FieldValue::Str(self.profile.clone().unwrap_or_default())
            }
            "client_format" | "clientFormat" | "format" => {
                FieldValue::Str(self.client_format.clone())
            }
            "session_id" | "sessionId" => {
                FieldValue::Str(self.session_id.clone().unwrap_or_default())
            }
            _ => FieldValue::Null,
        }
    }
}

/// Typed value resolved from a [`RouteContext`] field or script expression.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<FieldValue>),
}

impl FieldValue {
    pub fn as_bool_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::List(items) => !items.is_empty(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            Self::Str(s) => s.trim().parse::<f64>().ok(),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    pub fn to_string_lossy(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Self::Str(s) => s.clone(),
            Self::List(items) => items
                .iter()
                .map(Self::to_string_lossy)
                .collect::<Vec<_>>()
                .join(","),
        }
    }
}

/// Result of matching a [`RoutingRule`] against a [`RouteContext`].
#[derive(Debug, Clone, PartialEq)]
pub struct RuleMatch {
    pub rule_id: String,
    pub rule_name: String,
    pub target: String,
    pub fallback_targets: Vec<String>,
    pub rewrite_ops: Vec<RewriteOp>,
    pub stripped_model: Option<String>,
}

/// Evaluate a slice of `RoutingRule`s in ascending `priority` order and return the first match.
pub fn evaluate_rules(rules: &[RoutingRule], ctx: &RouteContext) -> Option<RuleMatch> {
    let mut ordered: Vec<&RoutingRule> = rules.iter().filter(|r| r.enabled).collect();
    ordered.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

    for rule in ordered {
        if let Some(matched) = evaluate_single_rule(rule, ctx) {
            return Some(matched);
        }
    }
    None
}

/// Evaluate a single `RoutingRule` against `ctx`.
pub fn evaluate_single_rule(rule: &RoutingRule, ctx: &RouteContext) -> Option<RuleMatch> {
    if !rule.enabled {
        return None;
    }

    match rule.match_kind {
        RuleMatchKind::Condition => {
            if rule.conditions.iter().all(|c| evaluate_condition(c, ctx)) {
                Some(RuleMatch {
                    rule_id: rule.id.clone(),
                    rule_name: rule.name.clone(),
                    target: rule.target.clone(),
                    fallback_targets: rule.fallback_targets.clone(),
                    rewrite_ops: rule.rewrite_ops.clone(),
                    stripped_model: None,
                })
            } else {
                None
            }
        }
        RuleMatchKind::ModelPrefix => {
            let prefix = rule.model_prefix.as_deref()?.trim();
            if prefix.is_empty() {
                return None;
            }
            let stripped = strip_prefix_smart(&ctx.model, prefix)?;
            if !rule.conditions.is_empty()
                && !rule.conditions.iter().all(|c| evaluate_condition(c, ctx))
            {
                return None;
            }
            let resolved_target = resolve_prefix_target(&rule.target, &stripped);
            Some(RuleMatch {
                rule_id: rule.id.clone(),
                rule_name: rule.name.clone(),
                target: resolved_target,
                fallback_targets: rule
                    .fallback_targets
                    .iter()
                    .map(|fb| resolve_prefix_target(fb, &stripped))
                    .collect(),
                rewrite_ops: rule.rewrite_ops.clone(),
                stripped_model: Some(stripped),
            })
        }
        RuleMatchKind::Script => {
            let script = rule.script.as_deref()?.trim();
            if script.is_empty() {
                return None;
            }
            match evaluate_script_expression(script, ctx) {
                Ok(true) => {
                    if !rule.conditions.is_empty()
                        && !rule.conditions.iter().all(|c| evaluate_condition(c, ctx))
                    {
                        return None;
                    }
                    Some(RuleMatch {
                        rule_id: rule.id.clone(),
                        rule_name: rule.name.clone(),
                        target: rule.target.clone(),
                        fallback_targets: rule.fallback_targets.clone(),
                        rewrite_ops: rule.rewrite_ops.clone(),
                        stripped_model: None,
                    })
                }
                Ok(false) => None,
                Err(err) => {
                    tracing::warn!(
                        rule_id = %rule.id,
                        rule_name = %rule.name,
                        error = %err,
                        "sandboxed routing script evaluation failed; failing closed"
                    );
                    None
                }
            }
        }
    }
}

/// Evaluate a single declarative [`RuleCondition`] covering all 10 CCR v3 operators.
pub fn evaluate_condition(cond: &RuleCondition, ctx: &RouteContext) -> bool {
    let field_val = ctx.resolve_field(&cond.field);
    match cond.operator {
        RuleOperator::Eq => values_equal(&field_val, &cond.value, cond.case_insensitive),
        RuleOperator::Neq => !values_equal(&field_val, &cond.value, cond.case_insensitive),
        RuleOperator::Contains => {
            let hay = field_val.to_string_lossy();
            let needle = json_to_string(&cond.value);
            if cond.case_insensitive {
                hay.to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
            } else {
                hay.contains(&needle)
            }
        }
        RuleOperator::NotContains => {
            let hay = field_val.to_string_lossy();
            let needle = json_to_string(&cond.value);
            if cond.case_insensitive {
                !hay.to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
            } else {
                !hay.contains(&needle)
            }
        }
        RuleOperator::StartsWith => {
            let hay = field_val.to_string_lossy();
            let prefix = json_to_string(&cond.value);
            if cond.case_insensitive {
                hay.to_ascii_lowercase()
                    .starts_with(&prefix.to_ascii_lowercase())
            } else {
                hay.starts_with(&prefix)
            }
        }
        RuleOperator::EndsWith => {
            let hay = field_val.to_string_lossy();
            let suffix = json_to_string(&cond.value);
            if cond.case_insensitive {
                hay.to_ascii_lowercase()
                    .ends_with(&suffix.to_ascii_lowercase())
            } else {
                hay.ends_with(&suffix)
            }
        }
        RuleOperator::Regex => {
            let hay = field_val.to_string_lossy();
            let pattern = json_to_string(&cond.value);
            condition_regex_matches(&pattern, cond.case_insensitive, &hay)
        }
        RuleOperator::Gt => match (field_val.as_f64(), json_to_f64(&cond.value)) {
            (Some(a), Some(b)) => a > b,
            _ => false,
        },
        RuleOperator::Lt => match (field_val.as_f64(), json_to_f64(&cond.value)) {
            (Some(a), Some(b)) => a < b,
            _ => false,
        },
        RuleOperator::In => match &cond.value {
            serde_json::Value::Array(items) => items
                .iter()
                .any(|item| values_equal(&field_val, item, cond.case_insensitive)),
            serde_json::Value::String(csv) => csv.split(',').any(|part| {
                let candidate = serde_json::Value::String(part.trim().to_string());
                values_equal(&field_val, &candidate, cond.case_insensitive)
            }),
            other => values_equal(&field_val, other, cond.case_insensitive),
        },
    }
}

/// Apply all rule [`RewriteOp`] mutations to a `CanonicalRequest` and mutable headers map.
pub fn apply_rewrite_ops(
    req: &mut CanonicalRequest,
    headers: &mut HashMap<String, String>,
    ops: &[RewriteOp],
) {
    for op in ops {
        match op {
            RewriteOp::SetModel { model } => {
                req.model = model.clone();
            }
            RewriteOp::SetTemperature { value } => {
                req.temperature = Some(*value);
            }
            RewriteOp::SetMaxTokens { value } => {
                req.max_tokens = Some(*value);
            }
            RewriteOp::SetHeader { name, value } => {
                headers.retain(|k, _| !k.eq_ignore_ascii_case(name));
                headers.insert(name.clone(), value.clone());
            }
            RewriteOp::RemoveHeader { name } => {
                headers.retain(|k, _| !k.eq_ignore_ascii_case(name));
            }
            RewriteOp::PrependSystem { text } => {
                if text.is_empty() {
                    continue;
                }
                match &mut req.system {
                    Some(existing) if !existing.is_empty() => {
                        let combined = format!("{text}\n{existing}");
                        *existing = combined;
                    }
                    _ => {
                        req.system = Some(text.clone());
                    }
                }
            }
            RewriteOp::AppendSystem { text } => {
                if text.is_empty() {
                    continue;
                }
                match &mut req.system {
                    Some(existing) if !existing.is_empty() => {
                        existing.push('\n');
                        existing.push_str(text);
                    }
                    _ => {
                        req.system = Some(text.clone());
                    }
                }
            }
            RewriteOp::SetThinking {
                enabled,
                budget_tokens,
                effort,
            } => {
                req.thinking = Some(ThinkingConfig {
                    enabled: *enabled,
                    budget_tokens: *budget_tokens,
                    effort: effort.clone(),
                });
            }
            RewriteOp::SetExtraParam { key, value } => {
                req.extra_params.insert(key.clone(), value.clone());
            }
        }
    }
}

// ── External Legacy Node.js CUSTOM_ROUTER_PATH Bridge ──────────────────────────

/// Bootstrap JS executed by `node -e` that loads the user's custom router module via `argv[1]`,
/// reads serialized `RouteContext` from stdin, invokes the exported function, and prints
/// `{"target":"..."}` to stdout.
const NODE_CUSTOM_ROUTER_BOOTSTRAP: &str = r#"
const fs = require('fs');
const path = require('path');
const { pathToFileURL } = require('url');

(async () => {
  const routerPath = process.argv[1];
  if (!routerPath) process.exit(0);
  const rawInput = fs.readFileSync(0, 'utf8');
  const ctx = rawInput.trim() ? JSON.parse(rawInput) : {};
  const absPath = path.resolve(routerPath);

  let mod;
  try {
    mod = require(absPath);
  } catch (err) {
    mod = await import(pathToFileURL(absPath).href);
  }

  const fn =
    typeof mod === 'function'
      ? mod
      : typeof mod?.default === 'function'
        ? mod.default
        : typeof mod?.router === 'function'
          ? mod.router
          : null;

  if (!fn) process.exit(0);

  const reqLike = {
    body: {
      model: ctx.model,
      stream: ctx.stream,
      system: ctx.system,
      messages: ctx.prompt ? [{ role: 'user', content: ctx.prompt }] : [],
    },
    headers: ctx.headers || {},
    tokenCount: ctx.estimated_tokens || 0,
    ...ctx,
  };

  const result = await fn(reqLike, ctx);
  if (typeof result === 'string' && result.trim().length > 0) {
    process.stdout.write(JSON.stringify({ target: result.trim() }));
  } else if (result && typeof result === 'object' && typeof result.target === 'string' && result.target.trim().length > 0) {
    process.stdout.write(JSON.stringify({ target: result.target.trim() }));
  }
})().catch((err) => {
  process.stderr.write(String(err && err.stack ? err.stack : err));
  process.exit(1);
});
"#;

/// Evaluate a legacy `claude-code-router` external JS custom router (`CUSTOM_ROUTER_PATH`)
/// via Node.js with the default 1500ms timeout and fail-open fallback.
pub async fn evaluate_custom_router_js(path: &Path, ctx: &RouteContext) -> Option<String> {
    evaluate_custom_router_js_with_timeout(
        path,
        ctx,
        Duration::from_millis(DEFAULT_CUSTOM_ROUTER_TIMEOUT_MS),
    )
    .await
}

/// Evaluate a legacy external JS custom router with a caller-specified timeout (fail-open).
pub async fn evaluate_custom_router_js_with_timeout(
    path: &Path,
    ctx: &RouteContext,
    timeout: Duration,
) -> Option<String> {
    if !path.exists() {
        tracing::warn!(path = %path.display(), "custom router JS file does not exist; failing open");
        return None;
    }

    let payload = match serde_json::to_vec(ctx) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(error = %err, "failed to serialize RouteContext for custom JS router");
            return None;
        }
    };

    let mut cmd = Command::new("node");
    cmd.arg("-e")
        .arg(NODE_CUSTOM_ROUTER_BOOTSTRAP)
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to spawn node for CUSTOM_ROUTER_PATH; failing open"
            );
            return None;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(err) = stdin.write_all(&payload).await {
            tracing::warn!(error = %err, "failed writing RouteContext to custom JS router stdin");
            return None;
        }
        drop(stdin);
    }

    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "custom JS router process failed; failing open");
            return None;
        }
        Err(_) => {
            tracing::warn!(
                path = %path.display(),
                timeout_ms = timeout.as_millis() as u64,
                "custom JS router timed out; failing open"
            );
            return None;
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        tracing::warn!(
            path = %path.display(),
            status = ?output.status.code(),
            stderr = %stderr.trim(),
            "custom JS router exited non-zero; failing open"
        );
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Parse last JSON line (in case user script called console.log earlier)
    for line in trimmed.lines().rev() {
        let line = line.trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line)
            && let Some(target) = val.get("target").and_then(|v| v.as_str())
        {
            let t = target.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }

    None
}

// ── Prefix & Condition Helpers ─────────────────────────────────────────────────

fn strip_prefix_smart(model: &str, prefix: &str) -> Option<String> {
    if let Some(rest) = model.strip_prefix(prefix) {
        return Some(rest.to_string());
    }
    let m_lower = model.to_ascii_lowercase();
    let p_lower = prefix.to_ascii_lowercase();
    if m_lower.starts_with(&p_lower) {
        // Safe char boundary slice via char count for ASCII/UTF-8 safety.
        let prefix_chars = prefix.chars().count();
        let rest: String = model.chars().skip(prefix_chars).collect();
        return Some(rest);
    }
    None
}

fn resolve_prefix_target(target_template: &str, stripped_model: &str) -> String {
    let trimmed = target_template.trim();
    if trimmed.contains("{model}") {
        return trimmed.replace("{model}", stripped_model);
    }
    if trimmed.contains("$model") {
        return trimmed.replace("$model", stripped_model);
    }
    if let Some(base) = trimmed.strip_suffix('*') {
        return format!("{base}{stripped_model}");
    }
    if (trimmed.ends_with(',') || trimmed.ends_with('/')) && !stripped_model.is_empty() {
        return format!("{trimmed}{stripped_model}");
    }
    trimmed.to_string()
}

// Cache only declarative rules. Script patterns can come from request data.
fn condition_regex_matches(pattern: &str, insensitive: bool, text: &str) -> bool {
    use parking_lot::RwLock;
    const CAPACITY: usize = 32;
    struct Entry {
        insensitive: bool,
        regex: Arc<regex::Regex>,
    }
    static CACHE: RwLock<VecDeque<Entry>> = RwLock::new(VecDeque::new());
    let matches_key =
        |entry: &Entry| entry.insensitive == insensitive && entry.regex.as_str() == pattern;
    let hit = CACHE
        .read()
        .iter()
        .find(|e| matches_key(e))
        .map(|e| Arc::clone(&e.regex));
    if let Some(regex) = hit {
        return regex.is_match(text);
    }
    // Compile and match outside the lock so unrelated requests can proceed.
    let Ok(regex) = compile_safe_regex(pattern, insensitive) else {
        return false;
    };
    let matched = regex.is_match(text);
    if pattern.len() <= 4096 {
        let mut cache = CACHE.write();
        if !cache.iter().any(matches_key) {
            if cache.len() == CAPACITY {
                cache.pop_front();
            }
            cache.push_back(Entry {
                insensitive,
                regex: Arc::new(regex),
            });
        }
    }
    matched
}

fn compile_safe_regex(pattern: &str, case_insensitive: bool) -> Result<regex::Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .size_limit(MAX_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))
}

fn json_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn json_to_f64(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        serde_json::Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn json_to_bool(v: &serde_json::Value) -> Option<bool> {
    match v {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        serde_json::Value::Number(n) => n.as_f64().map(|x| x != 0.0),
        _ => None,
    }
}

fn values_equal(field: &FieldValue, target: &serde_json::Value, case_insensitive: bool) -> bool {
    match field {
        FieldValue::Bool(b) => {
            if let Some(tb) = json_to_bool(target) {
                return *b == tb;
            }
            false
        }
        FieldValue::Num(n) => {
            if let Some(tn) = json_to_f64(target) {
                return (*n - tn).abs() < 1e-9;
            }
            false
        }
        FieldValue::Null => target.is_null() || target.as_str().is_some_and(str::is_empty),
        FieldValue::Str(s) => {
            let ts = json_to_string(target);
            if case_insensitive {
                s.eq_ignore_ascii_case(&ts)
            } else {
                s == &ts
            }
        }
        FieldValue::List(_) => {
            let s = field.to_string_lossy();
            let ts = json_to_string(target);
            if case_insensitive {
                s.eq_ignore_ascii_case(&ts)
            } else {
                s == ts
            }
        }
    }
}

// ── Sandboxed Expression Evaluator (Zero Unsafe, Zero Panics, Bounded) ─────────

/// Safely evaluate a sandboxed boolean/comparison/string/numeric routing expression.
///
/// Examples:
/// - `tokens > 60000 && has_tools`
/// - `model.startsWith("claude-") && !has_images`
/// - `prompt.includes("refactor")`
/// - `message_count >= 10`
/// - `header["x-tier"] == "pro" || model in ["gpt-5", "o3"]`
pub fn evaluate_script_expression(expr: &str, ctx: &RouteContext) -> Result<bool, String> {
    if expr.len() > MAX_SCRIPT_LEN {
        return Err(format!(
            "script length {} exceeds maximum {MAX_SCRIPT_LEN}",
            expr.len()
        ));
    }

    let tokens = tokenize(expr)?;
    if tokens.is_empty() {
        return Ok(false);
    }

    let mut parser = Parser::new(&tokens);
    let ast = parser.parse_expr(0)?;
    if parser.peek().is_some() {
        return Err(format!(
            "unexpected trailing token: {:?}",
            parser.peek().unwrap()
        ));
    }

    let mut evaluator = Evaluator { ctx, steps: 0 };
    let val = evaluator.eval(&ast, 0)?;
    Ok(val.as_bool_truthy())
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Comma,
    Question,
    Colon,
    Bang,
    AndAnd,
    OrOr,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    In,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < chars.len() {
        if tokens.len() >= MAX_SCRIPT_TOKENS {
            return Err(format!(
                "script token count exceeds maximum {MAX_SCRIPT_TOKENS}"
            ));
        }

        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        // String literal ('...' or "...")
        if ch == '"' || ch == '\'' {
            let quote = ch;
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    i += 1;
                    if i >= chars.len() {
                        return Err("unterminated escape sequence in string literal".into());
                    }
                    match chars[i] {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        '\'' => s.push('\''),
                        other => s.push(other),
                    }
                    i += 1;
                } else if c == quote {
                    closed = true;
                    i += 1;
                    break;
                } else {
                    s.push(c);
                    i += 1;
                }
            }
            if !closed {
                return Err("unterminated string literal".into());
            }
            tokens.push(Token::Str(s));
            continue;
        }

        // Number literal
        if ch.is_ascii_digit() {
            let start = i;
            let mut has_dot = false;
            while i < chars.len() {
                let c = chars[i];
                if c.is_ascii_digit() || c == '_' {
                    i += 1;
                } else if c == '.'
                    && !has_dot
                    && i + 1 < chars.len()
                    && chars[i + 1].is_ascii_digit()
                {
                    has_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_str: String = chars[start..i].iter().filter(|&&c| c != '_').collect();
            let n = num_str
                .parse::<f64>()
                .map_err(|_| format!("invalid number literal: '{num_str}'"))?;
            tokens.push(Token::Num(n));
            continue;
        }

        // Identifier or keyword
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            match ident.as_str() {
                "true" => tokens.push(Token::Bool(true)),
                "false" => tokens.push(Token::Bool(false)),
                "null" | "nil" | "undefined" => tokens.push(Token::Null),
                "and" => tokens.push(Token::AndAnd),
                "or" => tokens.push(Token::OrOr),
                "not" => tokens.push(Token::Bang),
                "in" => tokens.push(Token::In),
                _ => tokens.push(Token::Ident(ident)),
            }
            continue;
        }

        // Multi-character operators
        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        match (ch, next, next2) {
            ('=', Some('='), Some('=')) => {
                tokens.push(Token::EqEq);
                i += 3;
            }
            ('!', Some('='), Some('=')) => {
                tokens.push(Token::NotEq);
                i += 3;
            }
            ('=', Some('='), _) => {
                tokens.push(Token::EqEq);
                i += 2;
            }
            ('!', Some('='), _) => {
                tokens.push(Token::NotEq);
                i += 2;
            }
            ('<', Some('='), _) => {
                tokens.push(Token::LtEq);
                i += 2;
            }
            ('>', Some('='), _) => {
                tokens.push(Token::GtEq);
                i += 2;
            }
            ('&', Some('&'), _) => {
                tokens.push(Token::AndAnd);
                i += 2;
            }
            ('|', Some('|'), _) => {
                tokens.push(Token::OrOr);
                i += 2;
            }
            ('(', _, _) => {
                tokens.push(Token::LParen);
                i += 1;
            }
            (')', _, _) => {
                tokens.push(Token::RParen);
                i += 1;
            }
            ('[', _, _) => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            (']', _, _) => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            ('.', _, _) => {
                tokens.push(Token::Dot);
                i += 1;
            }
            (',', _, _) => {
                tokens.push(Token::Comma);
                i += 1;
            }
            ('?', _, _) => {
                tokens.push(Token::Question);
                i += 1;
            }
            (':', _, _) => {
                tokens.push(Token::Colon);
                i += 1;
            }
            ('!', _, _) => {
                tokens.push(Token::Bang);
                i += 1;
            }
            ('<', _, _) => {
                tokens.push(Token::Lt);
                i += 1;
            }
            ('>', _, _) => {
                tokens.push(Token::Gt);
                i += 1;
            }
            ('+', _, _) => {
                tokens.push(Token::Plus);
                i += 1;
            }
            ('-', _, _) => {
                tokens.push(Token::Minus);
                i += 1;
            }
            ('*', _, _) => {
                tokens.push(Token::Star);
                i += 1;
            }
            ('/', _, _) => {
                tokens.push(Token::Slash);
                i += 1;
            }
            ('%', _, _) => {
                tokens.push(Token::Percent);
                i += 1;
            }
            _ => {
                return Err(format!("unexpected character '{ch}' at position {i}"));
            }
        }
    }

    Ok(tokens)
}

#[derive(Debug, Clone)]
enum Expr {
    Literal(FieldValue),
    Ident(String),
    Array(Vec<Expr>),
    Unary {
        op: UnaryOp,
        rhs: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Property {
        object: Box<Expr>,
        name: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    MethodCall {
        object: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    FuncCall {
        name: String,
        args: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy)]
enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy)]
enum BinaryOp {
    Or,
    And,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    In,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn expect(&mut self, expected: &Token) -> Result<(), String> {
        match self.advance() {
            Some(tok) if tok == expected => Ok(()),
            Some(tok) => Err(format!("expected {expected:?}, found {tok:?}")),
            None => Err(format!("expected {expected:?}, reached end of expression")),
        }
    }

    fn check_depth(depth: usize) -> Result<(), String> {
        if depth > MAX_AST_DEPTH {
            Err(format!(
                "script expression nesting depth exceeds maximum {MAX_AST_DEPTH}"
            ))
        } else {
            Ok(())
        }
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        self.parse_ternary(depth + 1)
    }

    fn parse_ternary(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let cond = self.parse_or(depth + 1)?;
        if matches!(self.peek(), Some(Token::Question)) {
            self.advance();
            let then_branch = self.parse_expr(depth + 1)?;
            self.expect(&Token::Colon)?;
            let else_branch = self.parse_expr(depth + 1)?;
            Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch: Box::new(else_branch),
            })
        } else {
            Ok(cond)
        }
    }

    fn parse_or(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_and(depth + 1)?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.advance();
            let rhs = self.parse_and(depth + 1)?;
            lhs = Expr::Binary {
                op: BinaryOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_equality(depth + 1)?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.advance();
            let rhs = self.parse_equality(depth + 1)?;
            lhs = Expr::Binary {
                op: BinaryOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_relational(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::EqEq) => BinaryOp::Eq,
                Some(Token::NotEq) => BinaryOp::NotEq,
                _ => break,
            };
            self.advance();
            let rhs = self.parse_relational(depth + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_additive(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => BinaryOp::Lt,
                Some(Token::LtEq) => BinaryOp::LtEq,
                Some(Token::Gt) => BinaryOp::Gt,
                Some(Token::GtEq) => BinaryOp::GtEq,
                Some(Token::In) => BinaryOp::In,
                _ => break,
            };
            self.advance();
            let rhs = self.parse_additive(depth + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_additive(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_multiplicative(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinaryOp::Add,
                Some(Token::Minus) => BinaryOp::Sub,
                _ => break,
            };
            self.advance();
            let rhs = self.parse_multiplicative(depth + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_multiplicative(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut lhs = self.parse_unary(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinaryOp::Mul,
                Some(Token::Slash) => BinaryOp::Div,
                Some(Token::Percent) => BinaryOp::Rem,
                _ => break,
            };
            self.advance();
            let rhs = self.parse_unary(depth + 1)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        match self.peek() {
            Some(Token::Bang) => {
                self.advance();
                let rhs = self.parse_unary(depth + 1)?;
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    rhs: Box::new(rhs),
                })
            }
            Some(Token::Minus) => {
                self.advance();
                let rhs = self.parse_unary(depth + 1)?;
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    rhs: Box::new(rhs),
                })
            }
            _ => self.parse_postfix(depth + 1),
        }
    }

    fn parse_postfix(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        let mut expr = self.parse_primary(depth + 1)?;

        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.advance();
                    let name = match self.advance() {
                        Some(Token::Ident(s)) => s.clone(),
                        other => {
                            return Err(format!("expected property/method name, found {other:?}"));
                        }
                    };
                    if matches!(self.peek(), Some(Token::LParen)) {
                        self.advance();
                        let args = self.parse_arg_list(depth + 1)?;
                        expr = Expr::MethodCall {
                            object: Box::new(expr),
                            method: name,
                            args,
                        };
                    } else {
                        expr = Expr::Property {
                            object: Box::new(expr),
                            name,
                        };
                    }
                }
                Some(Token::LBracket) => {
                    self.advance();
                    let index = self.parse_expr(depth + 1)?;
                    self.expect(&Token::RBracket)?;
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                    };
                }
                Some(Token::LParen) => {
                    if let Expr::Ident(func_name) = expr {
                        self.advance();
                        let args = self.parse_arg_list(depth + 1)?;
                        expr = Expr::FuncCall {
                            name: func_name,
                            args,
                        };
                    } else {
                        return Err("cannot invoke non-identifier expression as function".into());
                    }
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    fn parse_arg_list(&mut self, depth: usize) -> Result<Vec<Expr>, String> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Token::RParen)) {
            self.advance();
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr(depth + 1)?);
            if matches!(self.peek(), Some(Token::Comma)) {
                self.advance();
                if matches!(self.peek(), Some(Token::RParen)) {
                    self.advance();
                    break;
                }
            } else {
                self.expect(&Token::RParen)?;
                break;
            }
        }
        Ok(args)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, String> {
        Self::check_depth(depth)?;
        match self.advance() {
            Some(Token::Bool(b)) => Ok(Expr::Literal(FieldValue::Bool(*b))),
            Some(Token::Num(n)) => Ok(Expr::Literal(FieldValue::Num(*n))),
            Some(Token::Str(s)) => Ok(Expr::Literal(FieldValue::Str(s.clone()))),
            Some(Token::Null) => Ok(Expr::Literal(FieldValue::Null)),
            Some(Token::Ident(name)) => Ok(Expr::Ident(name.clone())),
            Some(Token::LParen) => {
                let inner = self.parse_expr(depth + 1)?;
                self.expect(&Token::RParen)?;
                Ok(inner)
            }
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                if matches!(self.peek(), Some(Token::RBracket)) {
                    self.advance();
                    return Ok(Expr::Array(items));
                }
                loop {
                    items.push(self.parse_expr(depth + 1)?);
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.advance();
                        if matches!(self.peek(), Some(Token::RBracket)) {
                            self.advance();
                            break;
                        }
                    } else {
                        self.expect(&Token::RBracket)?;
                        break;
                    }
                }
                Ok(Expr::Array(items))
            }
            other => Err(format!("unexpected token in expression: {other:?}")),
        }
    }
}

struct Evaluator<'a> {
    ctx: &'a RouteContext,
    steps: usize,
}

impl<'a> Evaluator<'a> {
    fn step(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_AST_DEPTH {
            return Err("script evaluation depth limit exceeded".into());
        }
        self.steps += 1;
        if self.steps > MAX_EVAL_STEPS {
            return Err("script evaluation step limit exceeded".into());
        }
        Ok(())
    }

    fn eval(&mut self, expr: &Expr, depth: usize) -> Result<FieldValue, String> {
        self.step(depth)?;
        match expr {
            Expr::Literal(v) => Ok(v.clone()),
            Expr::Ident(name) => Ok(self.ctx.resolve_field(name)),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval(item, depth + 1)?);
                }
                Ok(FieldValue::List(out))
            }
            Expr::Unary { op, rhs } => {
                let val = self.eval(rhs, depth + 1)?;
                match op {
                    UnaryOp::Not => Ok(FieldValue::Bool(!val.as_bool_truthy())),
                    UnaryOp::Neg => {
                        let n = val.as_f64().ok_or("cannot negate non-numeric value")?;
                        Ok(FieldValue::Num(-n))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => match op {
                // Short-circuit logical operators
                BinaryOp::Or => {
                    let lv = self.eval(lhs, depth + 1)?;
                    if lv.as_bool_truthy() {
                        Ok(FieldValue::Bool(true))
                    } else {
                        let rv = self.eval(rhs, depth + 1)?;
                        Ok(FieldValue::Bool(rv.as_bool_truthy()))
                    }
                }
                BinaryOp::And => {
                    let lv = self.eval(lhs, depth + 1)?;
                    if !lv.as_bool_truthy() {
                        Ok(FieldValue::Bool(false))
                    } else {
                        let rv = self.eval(rhs, depth + 1)?;
                        Ok(FieldValue::Bool(rv.as_bool_truthy()))
                    }
                }
                _ => {
                    let lv = self.eval(lhs, depth + 1)?;
                    let rv = self.eval(rhs, depth + 1)?;
                    eval_binary_op(*op, lv, rv)
                }
            },
            Expr::Ternary {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval(cond, depth + 1)?.as_bool_truthy() {
                    self.eval(then_branch, depth + 1)
                } else {
                    self.eval(else_branch, depth + 1)
                }
            }
            Expr::Property { object, name } => {
                // Special support for `header.<name>` / `headers.<name>`
                if let Expr::Ident(obj_name) = object.as_ref()
                    && (obj_name == "header" || obj_name == "headers")
                {
                    return Ok(self
                        .ctx
                        .header(name)
                        .map(|s| FieldValue::Str(s.to_string()))
                        .unwrap_or(FieldValue::Null));
                }

                let obj_val = self.eval(object, depth + 1)?;
                match name.as_str() {
                    "length" | "len" => match obj_val {
                        FieldValue::Str(s) => Ok(FieldValue::Num(s.chars().count() as f64)),
                        FieldValue::List(items) => Ok(FieldValue::Num(items.len() as f64)),
                        _ => Ok(FieldValue::Num(0.0)),
                    },
                    _ => Ok(FieldValue::Null),
                }
            }
            Expr::Index { object, index } => {
                let idx_val = self.eval(index, depth + 1)?;
                if let Expr::Ident(obj_name) = object.as_ref()
                    && (obj_name == "header" || obj_name == "headers")
                {
                    let hdr_name = idx_val.to_string_lossy();
                    return Ok(self
                        .ctx
                        .header(&hdr_name)
                        .map(|s| FieldValue::Str(s.to_string()))
                        .unwrap_or(FieldValue::Null));
                }

                let obj_val = self.eval(object, depth + 1)?;
                match (obj_val, idx_val.as_f64()) {
                    (FieldValue::List(items), Some(n)) if n >= 0.0 => {
                        let idx = n as usize;
                        Ok(items.get(idx).cloned().unwrap_or(FieldValue::Null))
                    }
                    _ => Ok(FieldValue::Null),
                }
            }
            Expr::MethodCall {
                object,
                method,
                args,
            } => {
                let obj_val = self.eval(object, depth + 1)?;
                let mut eval_args = Vec::with_capacity(args.len());
                for arg in args {
                    eval_args.push(self.eval(arg, depth + 1)?);
                }
                eval_method_call(obj_val, method, &eval_args)
            }
            Expr::FuncCall { name, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for arg in args {
                    eval_args.push(self.eval(arg, depth + 1)?);
                }
                match name.as_str() {
                    "header" | "getHeader" => {
                        let key = eval_args
                            .first()
                            .map(FieldValue::to_string_lossy)
                            .unwrap_or_default();
                        Ok(self
                            .ctx
                            .header(&key)
                            .map(|s| FieldValue::Str(s.to_string()))
                            .unwrap_or(FieldValue::Null))
                    }
                    "len" | "length" => match eval_args.first() {
                        Some(FieldValue::Str(s)) => Ok(FieldValue::Num(s.chars().count() as f64)),
                        Some(FieldValue::List(items)) => Ok(FieldValue::Num(items.len() as f64)),
                        _ => Ok(FieldValue::Num(0.0)),
                    },
                    "lower" | "toLowerCase" => Ok(FieldValue::Str(
                        eval_args
                            .first()
                            .map(FieldValue::to_string_lossy)
                            .unwrap_or_default()
                            .to_ascii_lowercase(),
                    )),
                    "upper" | "toUpperCase" => Ok(FieldValue::Str(
                        eval_args
                            .first()
                            .map(FieldValue::to_string_lossy)
                            .unwrap_or_default()
                            .to_ascii_uppercase(),
                    )),
                    _ => Err(format!("unsupported sandboxed function: '{name}'")),
                }
            }
        }
    }
}

fn eval_binary_op(op: BinaryOp, lv: FieldValue, rv: FieldValue) -> Result<FieldValue, String> {
    match op {
        BinaryOp::Eq => Ok(FieldValue::Bool(field_values_equal(&lv, &rv))),
        BinaryOp::NotEq => Ok(FieldValue::Bool(!field_values_equal(&lv, &rv))),
        BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
            if let (Some(a), Some(b)) = (lv.as_f64(), rv.as_f64()) {
                let res = match op {
                    BinaryOp::Lt => a < b,
                    BinaryOp::LtEq => a <= b,
                    BinaryOp::Gt => a > b,
                    BinaryOp::GtEq => a >= b,
                    _ => unreachable!(),
                };
                Ok(FieldValue::Bool(res))
            } else {
                let a = lv.to_string_lossy();
                let b = rv.to_string_lossy();
                let res = match op {
                    BinaryOp::Lt => a < b,
                    BinaryOp::LtEq => a <= b,
                    BinaryOp::Gt => a > b,
                    BinaryOp::GtEq => a >= b,
                    _ => unreachable!(),
                };
                Ok(FieldValue::Bool(res))
            }
        }
        BinaryOp::In => match rv {
            FieldValue::List(items) => Ok(FieldValue::Bool(
                items.iter().any(|it| field_values_equal(&lv, it)),
            )),
            FieldValue::Str(hay) => {
                let needle = lv.to_string_lossy();
                Ok(FieldValue::Bool(hay.contains(&needle)))
            }
            _ => Ok(FieldValue::Bool(false)),
        },
        BinaryOp::Add => match (&lv, &rv) {
            (FieldValue::Str(_), _) | (_, FieldValue::Str(_)) => Ok(FieldValue::Str(format!(
                "{}{}",
                lv.to_string_lossy(),
                rv.to_string_lossy()
            ))),
            _ => {
                let a = lv.as_f64().ok_or("non-numeric operand for '+'")?;
                let b = rv.as_f64().ok_or("non-numeric operand for '+'")?;
                Ok(FieldValue::Num(a + b))
            }
        },
        BinaryOp::Sub => {
            let a = lv.as_f64().ok_or("non-numeric operand for '-'")?;
            let b = rv.as_f64().ok_or("non-numeric operand for '-'")?;
            Ok(FieldValue::Num(a - b))
        }
        BinaryOp::Mul => {
            let a = lv.as_f64().ok_or("non-numeric operand for '*'")?;
            let b = rv.as_f64().ok_or("non-numeric operand for '*'")?;
            Ok(FieldValue::Num(a * b))
        }
        BinaryOp::Div => {
            let a = lv.as_f64().ok_or("non-numeric operand for '/'")?;
            let b = rv.as_f64().ok_or("non-numeric operand for '/'")?;
            if b == 0.0 {
                return Err("division by zero in script expression".into());
            }
            Ok(FieldValue::Num(a / b))
        }
        BinaryOp::Rem => {
            let a = lv.as_f64().ok_or("non-numeric operand for '%'")?;
            let b = rv.as_f64().ok_or("non-numeric operand for '%'")?;
            if b == 0.0 {
                return Err("modulo by zero in script expression".into());
            }
            Ok(FieldValue::Num(a % b))
        }
        BinaryOp::Or | BinaryOp::And => unreachable!("handled with short-circuiting"),
    }
}

fn eval_method_call(
    obj: FieldValue,
    method: &str,
    args: &[FieldValue],
) -> Result<FieldValue, String> {
    match obj {
        FieldValue::List(items) => match method {
            "includes" | "contains" => {
                let Some(target) = args.first() else {
                    return Ok(FieldValue::Bool(false));
                };
                Ok(FieldValue::Bool(
                    items.iter().any(|it| field_values_equal(it, target)),
                ))
            }
            _ => Err(format!("unsupported list method: '{method}'")),
        },
        other => {
            let s = other.to_string_lossy();
            let arg0 = args
                .first()
                .map(FieldValue::to_string_lossy)
                .unwrap_or_default();
            match method {
                "startsWith" | "starts_with" => Ok(FieldValue::Bool(s.starts_with(&arg0))),
                "endsWith" | "ends_with" => Ok(FieldValue::Bool(s.ends_with(&arg0))),
                "includes" | "contains" => Ok(FieldValue::Bool(s.contains(&arg0))),
                "toLowerCase" | "to_lowercase" | "lower" => {
                    Ok(FieldValue::Str(s.to_ascii_lowercase()))
                }
                "toUpperCase" | "to_uppercase" | "upper" => {
                    Ok(FieldValue::Str(s.to_ascii_uppercase()))
                }
                "trim" => Ok(FieldValue::Str(s.trim().to_string())),
                "matches" | "test" => {
                    let re = compile_safe_regex(&arg0, false)?;
                    Ok(FieldValue::Bool(re.is_match(&s)))
                }
                _ => Err(format!("unsupported string method: '{method}'")),
            }
        }
    }
}

fn field_values_equal(a: &FieldValue, b: &FieldValue) -> bool {
    match (a, b) {
        (FieldValue::Null, FieldValue::Null) => true,
        (FieldValue::Bool(x), FieldValue::Bool(y)) => x == y,
        (FieldValue::Num(x), FieldValue::Num(y)) => (x - y).abs() < 1e-9,
        (FieldValue::Str(x), FieldValue::Str(y)) => x == y,
        (FieldValue::Null, FieldValue::Str(s)) | (FieldValue::Str(s), FieldValue::Null) => {
            s.is_empty()
        }
        (FieldValue::Num(x), FieldValue::Str(s)) | (FieldValue::Str(s), FieldValue::Num(x)) => {
            s.trim().parse::<f64>().is_ok_and(|y| (x - y).abs() < 1e-9)
        }
        (FieldValue::List(xs), FieldValue::List(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(u, v)| field_values_equal(u, v))
        }
        _ => false,
    }
}
