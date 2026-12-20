//! `claude-code-router`-compatible **Statusline Engine** for Claude Code and terminal shells.
//!
//! Parses Claude Code's stdin JSON payload (`model`, `workspace`, `cost`, `context_window`)
//! alongside Ultimate Router's live gateway status JSON and renders a clean, customizable
//! ANSI-colored or plain-text single-line status bar.

use std::path::Path;

use serde::{Deserialize, Serialize};
use ur_core::{GatewayStatus, UrError, UrResult};

// ANSI SGR escape sequences
const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const BLUE: &str = "\x1b[34m";
const MAGENTA: &str = "\x1b[35m";
const CYAN: &str = "\x1b[36m";

/// Flexible representation of Claude Code's `model` field (accepts either a plain string or object).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClaudeModelField {
    Id(String),
    Detail {
        #[serde(default)]
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
}

impl ClaudeModelField {
    /// Preferred human-readable model label (uses `id` when available, falling back to `display_name`).
    pub fn model_id(&self) -> Option<&str> {
        match self {
            Self::Id(s) => {
                let t = s.trim();
                (!t.is_empty()).then_some(t)
            }
            Self::Detail { id, display_name } => {
                let t = id.trim();
                if !t.is_empty() {
                    Some(t)
                } else {
                    display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                }
            }
        }
    }

    /// Optional display label if explicitly provided by Claude Code.
    pub fn display_name(&self) -> Option<&str> {
        match self {
            Self::Id(s) => {
                let t = s.trim();
                (!t.is_empty()).then_some(t)
            }
            Self::Detail { id, display_name } => display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let t = id.trim();
                    (!t.is_empty()).then_some(t)
                }),
        }
    }
}

/// Workspace path metadata sent by Claude Code's statusline hook.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeWorkspaceInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<String>,
}

/// Session cost and edit counters sent by Claude Code's statusline hook.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaudeCostInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_api_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines_added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines_removed: Option<u64>,
}

/// Current turn token usage inside Claude Code's `context_window` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeCurrentUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

impl ClaudeCurrentUsage {
    /// Total tokens occupying the context window in the current turn.
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_creation_input_tokens)
            .saturating_add(self.cache_read_input_tokens)
    }
}

/// Context window metrics sent by Claude Code's statusline hook.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaudeContextWindow {
    #[serde(default)]
    pub total_input_tokens: u64,
    #[serde(default)]
    pub total_output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percentage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_percentage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_usage: Option<ClaudeCurrentUsage>,
}

impl ClaudeContextWindow {
    /// Total cumulative session tokens (input + output, or current usage if cumulative is 0).
    pub fn total_tokens(&self) -> u64 {
        let cumulative = self
            .total_input_tokens
            .saturating_add(self.total_output_tokens);
        if cumulative > 0 {
            cumulative
        } else if let Some(ref cur) = self.current_usage {
            cur.context_tokens().saturating_add(cur.output_tokens)
        } else {
            0
        }
    }

    /// Context window utilization percentage (`0.0..=100.0`).
    pub fn effective_used_percentage(&self) -> Option<f64> {
        if let Some(pct) = self.used_percentage {
            return Some(pct.clamp(0.0, 100.0));
        }
        if let Some(rem) = self.remaining_percentage {
            return Some((100.0 - rem).clamp(0.0, 100.0));
        }
        let max_ctx = self.context_window_size.filter(|&n| n > 0)?;
        let active_tokens = self
            .current_usage
            .as_ref()
            .map(ClaudeCurrentUsage::context_tokens)
            .filter(|&n| n > 0)
            .unwrap_or_else(|| self.total_tokens());
        Some(((active_tokens as f64 / max_ctx as f64) * 100.0).clamp(0.0, 100.0))
    }
}

/// Complete Claude Code statusline stdin JSON payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaudeStatuslineInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ClaudeModelField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ClaudeWorkspaceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<ClaudeCostInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<ClaudeContextWindow>,
}

impl ClaudeStatuslineInput {
    /// Extract the shortest meaningful directory label from `workspace` or `cwd`.
    pub fn workspace_label(&self) -> Option<String> {
        let raw_path = self
            .workspace
            .as_ref()
            .and_then(|w| w.current_dir.as_deref().or(w.project_dir.as_deref()))
            .or(self.cwd.as_deref())?;
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        Path::new(trimmed)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| Some(trimmed.to_string()))
    }
}

/// Live Ultimate Router status JSON snapshot consumed by the statusline renderer.
///
/// Accepts direct deserialization of [`ur_core::GatewayStatus`] JSON as well as extended
/// live route metadata (`active_provider`, `active_model`, `active_scenario`, `session_cost_usd`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouterStatusSnapshot {
    #[serde(default)]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    pub active_providers: usize,
    #[serde(default)]
    pub healthy_providers: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_requests: Option<u64>,
}

impl From<&GatewayStatus> for RouterStatusSnapshot {
    fn from(status: &GatewayStatus) -> Self {
        Self {
            running: status.running,
            version: Some(status.version.clone()),
            host: Some(status.host.clone()),
            port: Some(status.port),
            active_providers: status.active_providers,
            healthy_providers: status.healthy_providers,
            active_provider: None,
            active_model: None,
            active_scenario: None,
            active_profile_id: status.active_profile_id.clone(),
            last_latency_ms: None,
            session_cost_usd: None,
            total_requests: Some(status.total_requests),
        }
    }
}

/// Customization flags controlling statusline segments and ANSI styling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatuslineOptions {
    pub ansi: bool,
    pub show_workspace: bool,
    pub show_provider_model: bool,
    pub show_scenario: bool,
    pub show_context: bool,
    pub show_tokens: bool,
    pub show_cost: bool,
    pub show_health: bool,
    pub separator: String,
    pub compact: bool,
}

impl Default for StatuslineOptions {
    fn default() -> Self {
        Self {
            ansi: true,
            show_workspace: true,
            show_provider_model: true,
            show_scenario: true,
            show_context: true,
            show_tokens: true,
            show_cost: true,
            show_health: true,
            separator: " │ ".to_string(),
            compact: false,
        }
    }
}

impl StatuslineOptions {
    /// Plain-text preset with zero ANSI escape codes (ideal for logs, pipes, and non-TTY shells).
    pub fn plain() -> Self {
        Self {
            ansi: false,
            ..Self::default()
        }
    }

    /// Compact ANSI preset omitting workspace name and using tight separators.
    pub fn compact_ansi() -> Self {
        Self {
            ansi: true,
            show_workspace: false,
            separator: " | ".to_string(),
            compact: true,
            ..Self::default()
        }
    }

    /// Compact plain-text preset.
    pub fn compact_plain() -> Self {
        Self {
            ansi: false,
            show_workspace: false,
            separator: " | ".to_string(),
            compact: true,
            ..Self::default()
        }
    }
}

/// Parse a Claude Code statusline stdin JSON payload.
pub fn parse_claude_statusline_input(json: &str) -> UrResult<ClaudeStatuslineInput> {
    serde_json::from_str(json)
        .map_err(|e| UrError::validation(format!("invalid Claude Code statusline JSON: {e}")))
}

/// Parse an Ultimate Router live status JSON payload (compatible with [`GatewayStatus`]).
pub fn parse_router_status(json: &str) -> UrResult<RouterStatusSnapshot> {
    serde_json::from_str(json)
        .map_err(|e| UrError::validation(format!("invalid Ultimate Router status JSON: {e}")))
}

/// Render a customizable statusline directly from raw JSON strings (e.g. CLI stdin + gateway HTTP body).
pub fn render_statusline_from_json(
    claude_stdin_json: Option<&str>,
    router_status_json: Option<&str>,
    options: &StatuslineOptions,
) -> UrResult<String> {
    let claude = match claude_stdin_json.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(parse_claude_statusline_input(raw)?),
        None => None,
    };
    let router = match router_status_json.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(parse_router_status(raw)?),
        None => None,
    };
    Ok(render_statusline(claude.as_ref(), router.as_ref(), options))
}

/// Render a formatted ANSI or plain-text statusline from parsed Claude Code and Ultimate Router snapshots.
pub fn render_statusline(
    claude: Option<&ClaudeStatuslineInput>,
    router: Option<&RouterStatusSnapshot>,
    options: &StatuslineOptions,
) -> String {
    let mut segments: Vec<String> = Vec::new();

    // 1. Workspace directory
    if options.show_workspace
        && let Some(ws) = claude.and_then(ClaudeStatuslineInput::workspace_label)
    {
        segments.push(paint(options.ansi, BLUE, &ws));
    }

    // 2. Active provider / model
    if options.show_provider_model {
        let model_label = resolve_provider_model_label(claude, router);
        if let Some(label) = model_label {
            let styled = if options.ansi {
                format!("{BOLD}{CYAN}{label}{RESET}")
            } else {
                label
            };
            segments.push(styled);
        }
    }

    // 3. Active scenario route (e.g., default, think, long_context, background, web_search)
    if options.show_scenario
        && let Some(scenario) = router
            .and_then(|r| r.active_scenario.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let badge = if options.compact {
            format!("[{scenario}]")
        } else {
            format!("route:{scenario}")
        };
        segments.push(paint(options.ansi, MAGENTA, &badge));
    }

    // 4. Token count & context window %
    if let Some(ctx) = claude.and_then(|c| c.context_window.as_ref()) {
        let mut parts = Vec::new();
        if options.show_tokens {
            let total = ctx.total_tokens();
            if total > 0 {
                parts.push(format!("{} tok", format_token_count(total)));
            }
        }
        let pct_opt = if options.show_context {
            ctx.effective_used_percentage()
        } else {
            None
        };
        if let Some(pct) = pct_opt {
            if options.compact {
                parts.push(format!("{pct:.0}%"));
            } else {
                parts.push(format!("ctx {pct:.0}%"));
            }
        }
        if !parts.is_empty() {
            let combined = parts.join(" ");
            let color = match pct_opt {
                Some(p) if p >= 85.0 => RED,
                Some(p) if p >= 60.0 => YELLOW,
                _ => GREEN,
            };
            segments.push(paint(options.ansi, color, &combined));
        }
    }

    // 5. Session cost
    if options.show_cost {
        let cost_usd = claude
            .and_then(|c| c.cost.as_ref())
            .and_then(|c| c.total_cost_usd)
            .or_else(|| router.and_then(|r| r.session_cost_usd));
        if let Some(cost) = cost_usd {
            let formatted = format_cost_usd(cost);
            segments.push(paint(options.ansi, YELLOW, &formatted));
        }
    }

    // 6. Ultimate Router gateway health
    if options.show_health {
        let (health_text, color) = format_gateway_health(router, options.compact);
        segments.push(paint(options.ansi, color, &health_text));
    }

    let sep = if options.ansi {
        format!("{DIM}{}{RESET}", options.separator)
    } else {
        options.separator.clone()
    };

    segments.join(&sep)
}

fn resolve_provider_model_label(
    claude: Option<&ClaudeStatuslineInput>,
    router: Option<&RouterStatusSnapshot>,
) -> Option<String> {
    let router_provider = router
        .and_then(|r| r.active_provider.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let router_model = router
        .and_then(|r| r.active_model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let claude_model = claude
        .and_then(|c| c.model.as_ref())
        .and_then(ClaudeModelField::model_id);

    let model = router_model.or(claude_model);
    match (router_provider, model) {
        (Some(p), Some(m)) => {
            // Avoid double-prefixing if model already starts with "provider/" or "provider,"
            if m.starts_with(&format!("{p}/")) || m.starts_with(&format!("{p},")) {
                Some(m.to_string())
            } else {
                Some(format!("{p}/{m}"))
            }
        }
        (None, Some(m)) => Some(m.to_string()),
        (Some(p), None) => Some(p.to_string()),
        (None, None) => None,
    }
}

fn format_gateway_health(
    router: Option<&RouterStatusSnapshot>,
    compact: bool,
) -> (String, &'static str) {
    let Some(status) = router else {
        return (
            if compact {
                "UR:OFF".into()
            } else {
                "UR OFFLINE".into()
            },
            RED,
        );
    };

    if !status.running {
        return (
            if compact {
                "UR:OFF".into()
            } else {
                "UR OFFLINE".into()
            },
            RED,
        );
    }

    let latency_suffix = status
        .last_latency_ms
        .map(|ms| format!(" {ms}ms"))
        .unwrap_or_default();

    if status.active_providers == 0 {
        return (
            if compact {
                format!("UR:UP{latency_suffix}")
            } else {
                format!("UR UP{latency_suffix}")
            },
            GREEN,
        );
    }

    let ratio = format!("{}/{}", status.healthy_providers, status.active_providers);
    if status.healthy_providers == 0 {
        (
            if compact {
                format!("UR:DOWN({ratio}){latency_suffix}")
            } else {
                format!("UR DOWN {ratio}{latency_suffix}")
            },
            RED,
        )
    } else if status.healthy_providers < status.active_providers {
        (
            if compact {
                format!("UR:DEG({ratio}){latency_suffix}")
            } else {
                format!("UR DEGRADED {ratio}{latency_suffix}")
            },
            YELLOW,
        )
    } else {
        (
            if compact {
                format!("UR:UP({ratio}){latency_suffix}")
            } else {
                format!("UR UP {ratio}{latency_suffix}")
            },
            GREEN,
        )
    }
}

fn paint(ansi: bool, color: &str, text: &str) -> String {
    if ansi {
        format!("{color}{text}{RESET}")
    } else {
        text.to_string()
    }
}

/// Format a token count compactly (`850`, `15.2k`, `1.4M`).
pub fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Format a USD cost figure cleanly (`$0.0000` for micro-spend, `$0.042` for cents, `$1.25` for dollars).
pub fn format_cost_usd(cost: f64) -> String {
    let clamped = if cost.is_finite() && cost >= 0.0 {
        cost
    } else {
        0.0
    };
    if clamped == 0.0 {
        "$0.00".to_string()
    } else if clamped < 0.01 {
        format!("${clamped:.4}")
    } else if clamped < 1.0 {
        format!("${clamped:.3}")
    } else {
        format!("${clamped:.2}")
    }
}
