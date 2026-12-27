//! Complete `clap` CLI subcommands and command handlers for **Ultimate Router** (`ur` / `ultimaterouter`).
//!
//! Supercharged drop-in replacement for `ccr` + `9router` + `OmniRoute` covering daemon control,
//! Kumo Web Console / native Rune GPU Desktop launch, 42 coding-agent launchers & config patchers,
//! 574-provider catalog search/OAuth/discovery/probing, scenario routing, 22-strategy combos,
//! declarative routing rules & simulation, CCR v1/v2/v3 migration, client API keys, telemetry logs,
//! usage analytics, Claude Code statusline, and stdio MCP ToolHub.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use rand::Rng;
use serde_json::{Value, json};
use ur_agents::{
    AgentCategory, StatuslineOptions, all_agents, apply_agent_config, apply_preset_to_config,
    build_agent_env, builtin_presets, detect_installed_agents_for_gateway, find_agent,
    generate_agent_snippet, render_statusline_from_json,
};
use ur_core::{
    ApiKeyPolicy, AuthKind, ComboConfig, ComboStrategy, ComboTarget, ProfileConfig,
    ProviderAccountConfig, ProviderCategory, RoutingRule, RuleMatchKind, UltimateConfig,
    WireFormat, db_path, estimate_text_tokens, import_ccr_config, lookup_model_pricing,
};
use ur_providers::{
    DynamicProviderRegistry, LocalCredentialDiscovery, OAuthLoginFlow, ProviderRegistry,
    ProviderSpec, apply_token_to_account, build_pkce_authorize_url, default_redirect_uri,
    infer_custom_provider_spec, poll_device_code_token, start_device_code_flow,
    test_provider_connection,
};
use ur_routing::{RouteInput, RoutingEngine};
use ur_storage::{Storage, redact_secret};
use uuid::Uuid;

use crate::daemon::{
    base_url_for, daemon_status, ensure_daemon_running, local_http_client,
    resolve_gateway_base_url, resolve_host_port, start_daemon, start_daemon_internal, stop_daemon,
};
use crate::mcp_stdio::run_mcp_stdio;

/// Sentinel error carrying a child process exit code so `main` can exit cleanly with the same status.
#[derive(Debug)]
pub struct ChildExitCode(pub i32);

impl fmt::Display for ChildExitCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "child process exited with status code {}", self.0)
    }
}

impl std::error::Error for ChildExitCode {}

// ── Top-Level Clap CLI Definition ──────────────────────────────────────────────

/// Ultimate Router — Unified multi-provider AI routing gateway, daemon, and agent launcher.
#[derive(Debug, Parser)]
#[command(
    name = "ur",
    version,
    about = "Ultimate Router — 574-provider AI gateway, 22-strategy combo router, 42-agent launcher & MCP ToolHub",
    propagate_version = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Start the Ultimate Router gateway daemon (background by default, or --foreground).
    Start {
        /// Host/interface to bind (defaults to configured server.host or 127.0.0.1).
        #[arg(long)]
        host: Option<String>,
        /// Port to bind (defaults to configured server.port or 3456).
        #[arg(long)]
        port: Option<u16>,
        /// Run in the foreground instead of detaching as a background daemon.
        #[arg(short, long)]
        foreground: bool,
    },

    /// Stop the running Ultimate Router gateway daemon gracefully.
    Stop,

    /// Restart the Ultimate Router gateway daemon.
    Restart {
        /// Host/interface to bind.
        #[arg(long)]
        host: Option<String>,
        /// Port to bind.
        #[arg(long)]
        port: Option<u16>,
    },

    /// Display live gateway status, PID, URL, provider health, circuits, requests & cost.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Run the gateway in the foreground and serve the embedded Kumo Web Console at /ui.
    #[command(visible_alias = "web")]
    Serve {
        /// Host/interface to bind (defaults to configured server.host or 127.0.0.1).
        #[arg(long)]
        host: Option<String>,
        /// Port to bind (defaults to configured server.port or 3456).
        #[arg(long)]
        port: Option<u16>,
        /// Internal flag set when spawned as a background daemon by `ur start`.
        #[arg(long, hide = true)]
        daemon_child: bool,
    },

    /// Launch the Ultimate Router UI (native Rune GPU desktop app, or --web browser console).
    Ui {
        /// Force opening the Kumo Web Console in the system default browser.
        #[arg(long)]
        web: bool,
        /// Gateway host override.
        #[arg(long)]
        host: Option<String>,
        /// Gateway port override.
        #[arg(long)]
        port: Option<u16>,
    },

    /// Ensure gateway is running and launch Claude Code wired to Ultimate Router.
    Code {
        /// Optional routing profile name or ID.
        #[arg(long)]
        profile: Option<String>,
        /// Optional explicit model or target override (e.g. `anthropic,claude-opus-4-6(high)`).
        #[arg(long)]
        model: Option<String>,
        /// Extra arguments passed directly to the `claude` CLI (use `-- <args>...`).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Ensure gateway is running and launch any of the 42 supported coding agents.
    Run {
        /// Coding agent ID or alias (e.g. `codex`, `opencode`, `aider`, `gemini-cli`).
        agent: String,
        /// Optional routing profile name or ID.
        #[arg(long)]
        profile: Option<String>,
        /// Optional explicit model or target override.
        #[arg(long)]
        model: Option<String>,
        /// Extra arguments passed directly to the agent CLI (use `-- <args>...`).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Manage the 574-provider catalog, configured accounts, OAuth, discovery & connectivity tests.
    Providers {
        #[command(subcommand)]
        command: ProvidersCommand,
    },

    /// Browse models and configure CCR-compatible automatic scenario routing.
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },

    /// Manage multi-target routing combos across all 22 load-balancing & failover strategies.
    Combos {
        #[command(subcommand)]
        command: CombosCommand,
    },

    /// Manage declarative routing rules and run dry-run route simulations.
    Rules {
        #[command(subcommand)]
        command: RulesCommand,
    },

    /// Discover, inspect, auto-patch, and export shell env for all 42 coding agents.
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },

    /// List and apply built-in routing presets and Mode Packs.
    #[command(visible_alias = "presets")]
    Preset {
        #[command(subcommand)]
        command: PresetCommand,
    },

    /// Import a legacy Claude Code Router (`~/.claude-code-router/config.json`) config into SQLite.
    ImportCcr {
        /// Path to CCR config.json (defaults to `~/.claude-code-router/config.json`).
        path: Option<PathBuf>,
    },

    /// Issue, inspect, and revoke client gateway API keys with RPM & budget policies.
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },

    /// Inspect recent persisted inference request logs.
    Logs {
        /// Maximum number of log entries to display.
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Filter logs by provider ID.
        #[arg(long)]
        provider: Option<String>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Display aggregated token usage, request volume, latency, and USD cost breakdown.
    Usage {
        /// Number of calendar days to aggregate.
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Render a single-line Claude Code statusline combining stdin telemetry + live gateway status.
    Statusline {
        /// Emit plain ASCII text without ANSI color escape codes.
        #[arg(long)]
        plain: bool,
    },

    /// Start the JSON-RPC 2.0 stdio MCP server exposing all 8 Ultimate Router ToolHub tools.
    Mcp,
}

#[derive(Debug, Subcommand)]
pub enum ProvidersCommand {
    /// List providers from the built-in 574-provider catalog (plus custom nodes).
    List {
        /// Filter by category (e.g. `api-key`, `oauth`, `free`, `local`, `search`, `embedding`).
        #[arg(long)]
        category: Option<String>,
        /// Show only providers offering a free tier.
        #[arg(long)]
        free: bool,
        /// Show only providers with at least one configured local account.
        #[arg(long)]
        configured: bool,
        /// Maximum number of rows to print.
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },

    /// Search the provider catalog by keyword, alias, model ID, or description.
    Search {
        /// Search query.
        query: String,
        /// Maximum number of matches to print.
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },

    /// Show full specification, wire format, OAuth metadata, models, and capabilities for a provider.
    Info {
        /// Provider ID or alias (e.g. `anthropic`, `deepseek`, `openrouter`).
        id: String,
    },

    /// Add or update a provider account with encrypted-at-rest credentials in SQLite.
    Add {
        /// Built-in provider ID/alias or custom provider ID.
        provider_id: String,
        /// Provider API key (stored AES-256-GCM encrypted in SQLite).
        #[arg(long)]
        api_key: Option<String>,
        /// Human-friendly display label for this account.
        #[arg(long)]
        label: Option<String>,
        /// Optional custom base URL override (required for custom compatible nodes).
        #[arg(long)]
        base_url: Option<String>,
        /// Optional comma-separated list of model IDs served by this account.
        #[arg(long)]
        models: Option<String>,
    },

    /// Remove a configured provider account by account ID.
    Remove {
        /// Account ID to remove.
        account_id: String,
    },

    /// Run a live upstream connectivity & model discovery test against a configured account.
    Test {
        /// Configured account ID (or provider ID when unambiguous).
        account_id: String,
    },

    /// Discover well-known API key env vars and local Ollama / LM Studio servers.
    Discover {
        /// Automatically import discovered credentials into Ultimate Router storage.
        #[arg(long)]
        import: bool,
        /// Skip localhost Ollama / LM Studio HTTP probes (environment variables only).
        #[arg(long)]
        no_probe: bool,
    },

    /// Initiate OAuth 2.0 PKCE authorization or RFC 8628 Device Code flow for an OAuth provider.
    Oauth {
        /// OAuth-capable provider ID or alias.
        provider_id: String,
        /// Optional redirect URI override for PKCE flow.
        #[arg(long)]
        redirect_uri: Option<String>,
        /// Prefer RFC 8628 Device Code flow when a provider supports both PKCE and Device Code.
        #[arg(long)]
        device: bool,
        /// Wait for device approval or a browser callback and save the account.
        #[arg(long)]
        poll: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ModelsCommand {
    /// List models across the built-in catalog or configured accounts.
    List {
        /// Filter by provider ID or alias.
        #[arg(long)]
        provider: Option<String>,
        /// Case-insensitive substring filter on model or provider ID.
        #[arg(long)]
        search: Option<String>,
        /// Only show models from configured accounts and active combos.
        #[arg(long)]
        configured: bool,
        /// Maximum number of models to display.
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },

    /// Assign an automatic CCR scenario target (`default|background|think|long-context|web-search|image`).
    Route {
        /// Scenario name (`default`, `background`, `think`, `long-context`, `web-search`, `image`).
        scenario: String,
        /// Routing target (e.g. `anthropic,claude-opus-4-6(high)`, `deepseek/deepseek-chat`, or `none` to clear).
        target: String,
    },

    /// Display the active automatic scenario routing table.
    Scenarios,
}

#[derive(Debug, Subcommand)]
pub enum CombosCommand {
    /// List all configured multi-target combos.
    List,

    /// Create or update a combo with a load-balancing/failover strategy.
    Create {
        /// Unique combo name (used as a virtual model name in requests).
        name: String,
        /// Strategy (e.g. `priority`, `fallback`, `round-robin`, `weighted`, `cost-optimized`, `latency`, `fusion`, `pipeline`, `auto`).
        #[arg(long)]
        strategy: String,
        /// Comma-separated list of targets (e.g. `anthropic/claude-opus-4-6,openai/gpt-5` or semicolon-separated `provider,model`).
        #[arg(long)]
        targets: String,
        /// Optional judge model (used by `fusion` combos to synthesize panel outputs).
        #[arg(long)]
        judge: Option<String>,
    },

    /// Delete a combo by name or ID.
    Delete {
        /// Combo name or ID.
        name_or_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum RulesCommand {
    /// List all configured routing rules ordered by priority.
    List,

    /// Add a model-prefix routing rule.
    Add {
        /// Human-readable rule name.
        name: String,
        /// Model name prefix to match (e.g. `claude-`, `gpt-5`, `o3`).
        #[arg(long)]
        prefix: String,
        /// Target provider/model or combo to route matched requests to.
        #[arg(long)]
        target: String,
        /// Rule evaluation priority (lower numbers run first).
        #[arg(long, default_value_t = 10)]
        priority: i32,
    },

    /// Delete a routing rule by ID.
    Delete {
        /// Rule ID to delete.
        id: String,
    },

    /// Run a side-effect-free dry-run route simulation and inspect the full decision trace.
    Simulate(SimulateArgs),
}

#[derive(Debug, Args)]
pub struct SimulateArgs {
    /// Requested model, thinking-suffixed spec (e.g. `claude-opus-4-6(high)`), combo, or target.
    pub model: String,
    /// Optional sample user prompt text.
    #[arg(long)]
    pub prompt: Option<String>,
    /// Override estimated input token count (triggers `long-context` when exceeding threshold).
    #[arg(long)]
    pub tokens: Option<u64>,
    /// Simulate a multimodal request containing images.
    #[arg(long)]
    pub images: bool,
    /// Simulate a request declaring tool/function definitions.
    #[arg(long)]
    pub tools: bool,
    /// Simulate a request with extended thinking/reasoning enabled.
    #[arg(long)]
    pub thinking: bool,
    /// Optional routing profile override.
    #[arg(long)]
    pub profile: Option<String>,
    /// Output machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum AgentsCommand {
    /// List all 42 supported coding agents, CLIs, IDEs, and ACP backends.
    List {
        /// Show only agents detected as installed locally.
        #[arg(long)]
        installed: bool,
        /// Filter by category (`cli-coder`, `ide-extension`, `desktop-ide`, `agent-framework`, `cloud-agent`, `acp-backend`).
        #[arg(long)]
        category: Option<String>,
    },

    /// Scan this machine for installed coding agents and check which point at Ultimate Router.
    Detect,

    /// Auto-patch (with `.ur.bak` backup) or display setup instructions for an agent.
    Setup {
        /// Agent ID or alias (e.g. `claude-code`, `codex`, `opencode`, `aider`).
        agent_id: String,
        /// Preview changes without writing to disk.
        #[arg(long)]
        dry_run: bool,
        /// Optional explicit default model to write into the agent configuration.
        #[arg(long)]
        model: Option<String>,
    },

    /// Print POSIX shell `export` statements for an agent (ready for `eval "$(ur agents env ...)"`).
    Env {
        /// Agent ID or alias.
        agent_id: String,
        /// Optional explicit model override.
        #[arg(long)]
        model: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum PresetCommand {
    /// List all built-in routing presets and OmniRoute Mode Packs.
    List,

    /// Apply a built-in preset to the persisted Ultimate Router configuration.
    Apply {
        /// Preset ID (e.g. `cost-saver`, `quality-first`, `ship-fast`, `claude-hybrid-deepseek`).
        preset_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum KeysCommand {
    /// List all issued gateway client API keys and cumulative usage.
    List,

    /// Issue a new gateway client API key with optional RPM and daily USD budget limits.
    Create {
        /// Human-friendly key name (e.g. `ci-runner`, `claude-laptop`).
        name: String,
        /// Optional requests-per-minute limit.
        #[arg(long)]
        rpm: Option<u32>,
        /// Optional daily spend budget in USD.
        #[arg(long)]
        budget: Option<f64>,
    },

    /// Revoke an issued gateway client API key by ID (or unique ID prefix).
    Revoke {
        /// API key ID (or unique prefix) to revoke.
        id: String,
        /// Permanently delete the key record instead of marking it disabled/revoked.
        #[arg(long)]
        delete: bool,
    },
}

// ── Top-Level Dispatcher ───────────────────────────────────────────────────────

/// Execute a parsed [`Cli`] command asynchronously.
pub async fn execute(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Start {
            host,
            port,
            foreground,
        } => {
            let (h, p) = resolve_host_port(host.as_deref(), port);
            start_daemon(&h, p, foreground).await
        }
        Commands::Stop => {
            let _ = stop_daemon().await?;
            Ok(())
        }
        Commands::Restart { host, port } => {
            let _ = stop_daemon().await?;
            let (h, p) = resolve_host_port(host.as_deref(), port);
            start_daemon(&h, p, false).await
        }
        Commands::Status { json } => daemon_status(json).await,
        Commands::Serve {
            host,
            port,
            daemon_child,
        } => {
            let (h, p) = resolve_host_port(host.as_deref(), port);
            start_daemon_internal(&h, p, true, daemon_child).await
        }
        Commands::Ui { web, host, port } => cmd_ui(web, host.as_deref(), port).await,
        Commands::Code {
            profile,
            model,
            args,
        } => cmd_code(profile.as_deref(), model.as_deref(), &args).await,
        Commands::Run {
            agent,
            profile,
            model,
            args,
        } => cmd_run(&agent, profile.as_deref(), model.as_deref(), &args).await,
        Commands::Providers { command } => cmd_providers(command).await,
        Commands::Models { command } => cmd_models(command),
        Commands::Combos { command } => cmd_combos(command),
        Commands::Rules { command } => cmd_rules(command),
        Commands::Agents { command } => cmd_agents(command),
        Commands::Preset { command } => cmd_preset(command),
        Commands::ImportCcr { path } => cmd_import_ccr(path.as_deref()),
        Commands::Keys { command } => cmd_keys(command),
        Commands::Logs {
            limit,
            provider,
            json,
        } => cmd_logs(limit, provider.as_deref(), json),
        Commands::Usage { days, json } => cmd_usage(days, json),
        Commands::Statusline { plain } => cmd_statusline(plain).await,
        Commands::Mcp => run_mcp_stdio().await,
    }
}

// ── UI Launcher (`ur ui`) ──────────────────────────────────────────────────────

async fn cmd_ui(force_web: bool, host: Option<&str>, port: Option<u16>) -> Result<()> {
    let base_url = ensure_daemon_running(host, port).await?;
    let web_url = format!("{base_url}/ui");

    if !force_web && let Some(desktop_bin) = locate_desktop_binary() {
        println!(
            "Launching Ultimate Router native desktop app ({}) -> {base_url}",
            desktop_bin.display()
        );
        let mut cmd = Command::new(&desktop_bin);
        cmd.env("ULTIMATE_ROUTER_URL", &base_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn().with_context(|| {
            format!(
                "failed to launch ur-desktop binary at '{}'",
                desktop_bin.display()
            )
        })?;
        return Ok(());
    }

    if !force_web {
        println!(
            "Native `ur-desktop` binary not found alongside `ur`; opening Kumo Web Console instead."
        );
    }
    println!("Opening Kumo Web Console: {web_url}");
    if let Err(err) = open_in_browser(&web_url) {
        println!("Could not automatically open browser ({err}).");
        println!("Open this URL manually: {web_url}");
    }
    Ok(())
}

/// Locate the sibling `ur-desktop` binary next to the current executable or on `PATH`.
pub fn locate_desktop_binary() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "ur-desktop.exe"
    } else {
        "ur-desktop"
    };

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    which::which("ur-desktop").ok()
}

fn open_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let status = Command::new("open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;

    #[cfg(target_os = "linux")]
    let status = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;

    #[cfg(target_os = "windows")]
    let status = Command::new("cmd")
        .args(["/C", "start", "", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let status = bail!("browser launch is unsupported on this platform");

    if !status.success() {
        bail!("browser launcher exited with {status}");
    }
    Ok(())
}

// ── Agent Launchers (`ur code` & `ur run`) ─────────────────────────────────────

/// Build the complete Claude Code environment map used by `ur code`.
pub fn build_claude_code_env(
    base_url: &str,
    config: &UltimateConfig,
    profile: Option<&ProfileConfig>,
    model_override: Option<&str>,
) -> BTreeMap<String, String> {
    let api_key = effective_client_api_key(config);
    let effective_model = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            profile
                .and_then(|p| p.default_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let mut env = build_agent_env("claude-code", base_url, &api_key, effective_model);
    let clean_base = ur_agents::normalize_root_url(base_url);

    // Explicitly guarantee Claude Code CCR-compatible variables
    env.insert("ANTHROPIC_BASE_URL".to_string(), clean_base);
    env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), api_key);
    env.insert(
        "API_TIMEOUT_MS".to_string(),
        config.server.api_timeout_ms.to_string(),
    );
    env.insert("CLAUDE_CODE_USE_BEDROCK".to_string(), "0".to_string());

    if let Some(p) = profile {
        env.insert("UR_PROFILE".to_string(), p.name.clone());
        for (k, v) in &p.env_overrides {
            env.insert(k.clone(), v.clone());
        }
    }

    env
}

async fn cmd_code(
    profile_name: Option<&str>,
    model_override: Option<&str>,
    args: &[String],
) -> Result<()> {
    let base_url = ensure_daemon_running(None, None).await?;
    let config = load_config_or_default()?;
    let profile = resolve_profile(&config, profile_name)?;
    let env = build_claude_code_env(&base_url, &config, profile.as_ref(), model_override);

    let claude_bin = which::which("claude").map_err(|_| {
        anyhow::anyhow!(
            "`claude` binary was not found on PATH.\nInstall Claude Code via: npm install -g @anthropic-ai/claude-code"
        )
    })?;

    spawn_interactive(&claude_bin, args, &env)
}

async fn cmd_run(
    agent_id: &str,
    profile_name: Option<&str>,
    model_override: Option<&str>,
    args: &[String],
) -> Result<()> {
    let spec = find_agent(agent_id).ok_or_else(|| {
        let suggestions: Vec<&str> = all_agents()
            .iter()
            .filter(|a| {
                a.id.contains(&agent_id.to_ascii_lowercase())
                    || a.name
                        .to_ascii_lowercase()
                        .contains(&agent_id.to_ascii_lowercase())
            })
            .take(5)
            .map(|a| a.id)
            .collect();
        if suggestions.is_empty() {
            anyhow::anyhow!(
                "unknown coding agent '{agent_id}'. Run `ur agents list` to view all 42 supported agents."
            )
        } else {
            anyhow::anyhow!(
                "unknown coding agent '{agent_id}'. Did you mean: {}?",
                suggestions.join(", ")
            )
        }
    })?;

    let base_url = ensure_daemon_running(None, None).await?;
    let config = load_config_or_default()?;
    let profile = resolve_profile(&config, profile_name)?;
    let api_key = effective_client_api_key(&config);

    let effective_model = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            profile
                .as_ref()
                .and_then(|p| p.default_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let mut env = build_agent_env(spec.id, &base_url, &api_key, effective_model);
    if let Some(ref p) = profile {
        env.insert("UR_PROFILE".to_string(), p.name.clone());
        for (k, v) in &p.env_overrides {
            env.insert(k.clone(), v.clone());
        }
    }

    // Resolve CLI launch binary + default flags from AgentSpec
    let (program_name, base_args) = if let Some(cmd) = spec.launch_command {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().unwrap_or(spec.id).to_string();
        let rest: Vec<String> = parts.map(ToString::to_string).collect();
        (prog, rest)
    } else if let Some(&bin) = spec.binary_names.first() {
        (bin.to_string(), Vec::new())
    } else {
        let snippet = generate_agent_snippet(spec.id, &base_url, &api_key, effective_model)?;
        println!(
            "{} ({}) is a GUI/extension agent without a direct CLI launcher.",
            spec.name, spec.id
        );
        println!("\nSetup instructions:\n{}", snippet.instructions);
        if !snippet.shell_exports.is_empty() {
            println!("\nEnvironment variables:\n{}", snippet.shell_exports);
        }
        return Ok(());
    };

    let resolved_bin = which::which(&program_name).map_err(|_| {
        anyhow::anyhow!(
            "executable '{program_name}' for agent '{}' ({}) was not found on PATH.\nRun `ur agents setup {}` for configuration instructions.",
            spec.name,
            spec.id,
            spec.id
        )
    })?;

    let mut full_args = base_args;
    full_args.extend(args.iter().cloned());
    spawn_interactive(&resolved_bin, &full_args, &env)
}

fn spawn_interactive(
    program: &Path,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<()> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .with_context(|| format!("failed to spawn '{}'", program.display()))?;

    if !status.success() {
        let code = status.code().unwrap_or(1);
        return Err(anyhow::Error::new(ChildExitCode(code)));
    }
    Ok(())
}

// ── Providers (`ur providers ...`) ─────────────────────────────────────────────

async fn cmd_providers(command: ProvidersCommand) -> Result<()> {
    match command {
        ProvidersCommand::List {
            category,
            free,
            configured,
            limit,
        } => {
            let cfg = load_config_or_default()?;
            let registry = build_synced_registry(&cfg);
            let cat_filter = category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
                .map(ProviderCategory::from_str)
                .transpose()
                .map_err(|e| anyhow::anyhow!("{e}"))?;

            let configured_ids: HashSet<String> = cfg
                .providers
                .iter()
                .map(|acc| {
                    registry
                        .get(&acc.provider_id)
                        .map(|s| s.id)
                        .unwrap_or_else(|| acc.provider_id.clone())
                })
                .collect();

            let mut specs = registry.search("", cat_filter, None, free);
            if configured {
                specs.retain(|s| configured_ids.contains(&s.id));
            }
            let total = specs.len();
            specs.truncate(limit);

            println!(
                "Providers (showing {} of {}, total catalog: {}):",
                specs.len(),
                total,
                registry.len()
            );
            println!(
                "{:<26} {:<24} {:<12} {:<18} {:<10} {:<5} {:<4} MODELS",
                "ID", "NAME", "CATEGORY", "WIRE", "AUTH", "FREE", "CFG"
            );
            println!("{}", "-".repeat(110));
            for spec in &specs {
                let is_cfg = if configured_ids.contains(&spec.id) {
                    "yes"
                } else {
                    "-"
                };
                let is_free = if spec.free_tier { "yes" } else { "-" };
                println!(
                    "{:<26} {:<24} {:<12} {:<18} {:<10} {:<5} {:<4} {}",
                    truncate(&spec.id, 25),
                    truncate(&spec.name, 23),
                    truncate(spec.category.as_str(), 11),
                    truncate(spec.wire_format.as_str(), 17),
                    truncate(spec.auth_kind.as_str(), 9),
                    is_free,
                    is_cfg,
                    spec.default_models.len()
                );
            }
            Ok(())
        }

        ProvidersCommand::Search { query, limit } => {
            let cfg = load_config_or_default()?;
            let registry = build_synced_registry(&cfg);
            let mut matches = registry.search(&query, None, None, false);
            let total = matches.len();
            matches.truncate(limit);

            println!(
                "Search results for '{query}' (showing {} of {} matches):",
                matches.len(),
                total
            );
            if matches.is_empty() {
                println!("  No matching providers found.");
                return Ok(());
            }

            println!(
                "{:<26} {:<24} {:<12} {:<18} {:<5} SAMPLE MODELS",
                "ID", "NAME", "CATEGORY", "WIRE", "FREE"
            );
            println!("{}", "-".repeat(110));
            for spec in &matches {
                let sample: Vec<&str> = spec
                    .default_models
                    .iter()
                    .take(3)
                    .map(String::as_str)
                    .collect();
                println!(
                    "{:<26} {:<24} {:<12} {:<18} {:<5} {}",
                    truncate(&spec.id, 25),
                    truncate(&spec.name, 23),
                    truncate(spec.category.as_str(), 11),
                    truncate(spec.wire_format.as_str(), 17),
                    if spec.free_tier { "yes" } else { "-" },
                    truncate(&sample.join(", "), 40)
                );
            }
            Ok(())
        }

        ProvidersCommand::Info { id } => {
            let cfg = load_config_or_default()?;
            let registry = build_synced_registry(&cfg);
            let spec = registry.get(&id).ok_or_else(|| {
                anyhow::anyhow!(
                    "provider '{id}' not found in catalog. Try `ur providers search {id}`."
                )
            })?;

            println!("{} ({})", spec.name, spec.id);
            if !spec.description.is_empty() {
                println!("  Description : {}", spec.description);
            }
            if !spec.aliases.is_empty() {
                println!("  Aliases     : {}", spec.aliases.join(", "));
            }
            println!("  Category    : {}", spec.category);
            println!("  Wire Format : {}", spec.wire_format);
            println!("  Auth Kind   : {}", spec.auth_kind);
            if let Some(ref header) = spec.auth_header {
                println!("  Auth Header : {header}");
            }
            println!("  Base URL    : {}", spec.base_url);
            if let Some(ref models_url) = spec.models_url {
                println!("  Models URL  : {models_url}");
            }
            if let Some(ref website) = spec.website {
                println!("  Website     : {website}");
            }
            println!(
                "  Free Tier   : {}",
                if spec.free_tier { "yes" } else { "no" }
            );
            if !spec.capabilities.is_empty() {
                let caps: Vec<&str> = spec.capabilities.iter().map(|c| c.as_str()).collect();
                println!("  Capabilities: {}", caps.join(", "));
            }
            if !spec.sources.is_empty() {
                println!("  Sources     : {}", spec.sources.join(", "));
            }
            if !spec.extra_headers.is_empty() {
                let hdrs: Vec<String> = spec
                    .extra_headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect();
                println!("  Headers     : {}", hdrs.join("; "));
            }
            if let Some(ref oauth) = spec.oauth {
                println!("  OAuth       :");
                if let Some(ref url) = oauth.auth_url {
                    println!("    auth_url      : {url}");
                }
                if let Some(ref url) = oauth.token_url {
                    println!("    token_url     : {url}");
                }
                if let Some(ref url) = oauth.device_url {
                    println!("    device_url    : {url}");
                }
                if let Some(ref cid) = oauth.client_id {
                    println!("    client_id     : {cid}");
                }
                if !oauth.scopes.is_empty() {
                    println!("    scopes        : {}", oauth.scopes.join(" "));
                }
                if let Some(port) = oauth.callback_port {
                    println!("    callback_port : {port}");
                }
            }

            println!("  Models ({}) :", spec.default_models.len());
            for model in spec.default_models.iter().take(25) {
                println!("    - {model}");
            }
            if spec.default_models.len() > 25 {
                println!(
                    "    ... and {} more (use `ur models list --provider {}`)",
                    spec.default_models.len() - 25,
                    spec.id
                );
            }

            let accounts: Vec<&ProviderAccountConfig> = cfg
                .providers
                .iter()
                .filter(|acc| {
                    let canon = registry
                        .get(&acc.provider_id)
                        .map(|s| s.id)
                        .unwrap_or_else(|| acc.provider_id.clone());
                    canon == spec.id
                })
                .collect();
            if !accounts.is_empty() {
                println!("  Configured Accounts ({}):", accounts.len());
                for acc in accounts {
                    let key_preview = acc
                        .api_key
                        .as_deref()
                        .map(redact_secret)
                        .or_else(|| {
                            acc.oauth_access_token
                                .as_deref()
                                .map(|_| "<oauth-token>".to_string())
                        })
                        .unwrap_or_else(|| "<none>".to_string());
                    println!(
                        "    - id={} label='{}' enabled={} key={}",
                        acc.id, acc.label, acc.enabled, key_preview
                    );
                }
            }
            Ok(())
        }

        ProvidersCommand::Add {
            provider_id,
            api_key,
            label,
            base_url,
            models,
        } => {
            let store = open_storage()?;
            let registry = ProviderRegistry::global();
            let spec = registry.get(&provider_id);

            let canonical_provider_id = spec
                .map(|s| s.id.clone())
                .unwrap_or_else(|| provider_id.trim().to_string());

            if spec.is_none()
                && base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none()
            {
                bail!(
                    "provider '{provider_id}' is not in the built-in catalog; supply `--base-url <url>` to register a custom compatible provider"
                );
            }

            let clean_key = api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            if clean_key.is_none()
                && spec.is_some_and(|s| {
                    matches!(
                        s.auth_kind,
                        AuthKind::ApiKey
                            | AuthKind::Bearer
                            | AuthKind::XApiKey
                            | AuthKind::CustomHeader
                    )
                })
            {
                bail!(
                    "provider '{canonical_provider_id}' requires `--api-key <key>` (auth_kind={})",
                    spec.unwrap().auth_kind
                );
            }

            let existing = store.list_provider_accounts()?;
            let account_id = if existing.iter().any(|a| a.id == canonical_provider_id) {
                format!(
                    "{canonical_provider_id}-{}",
                    &Uuid::new_v4().simple().to_string()[..6]
                )
            } else {
                canonical_provider_id.clone()
            };

            let display_label = label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    spec.map(|s| s.name.clone())
                        .unwrap_or_else(|| canonical_provider_id.clone())
                });

            let parsed_models: Vec<String> = models
                .as_deref()
                .map(|csv| {
                    csv.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();

            let account = ProviderAccountConfig {
                id: account_id.clone(),
                provider_id: canonical_provider_id.clone(),
                label: display_label.clone(),
                enabled: true,
                api_key: clean_key.clone(),
                base_url_override: base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                models: parsed_models,
                ..ProviderAccountConfig::default()
            };

            store.upsert_provider_account(&account)?;

            println!("Added provider account '{account_id}' ({display_label}).");
            println!("  Provider : {canonical_provider_id}");
            if let Some(ref key) = clean_key {
                println!(
                    "  API Key  : {} (AES-256-GCM encrypted)",
                    redact_secret(key)
                );
            }
            if let Some(ref url) = account.base_url_override {
                println!("  Base URL : {url}");
            }
            if !account.models.is_empty() {
                println!("  Models   : {}", account.models.join(", "));
            }
            println!("Test connectivity anytime with: ur providers test {account_id}");
            Ok(())
        }

        ProvidersCommand::Remove { account_id } => {
            let store = open_storage()?;
            if store.delete_provider_account(&account_id)? {
                println!("Removed provider account '{account_id}'.");
                Ok(())
            } else {
                bail!("provider account '{account_id}' not found");
            }
        }

        ProvidersCommand::Test { account_id } => {
            let store = open_storage()?;
            let account = find_account_flexible(&store, &account_id)?;
            let cfg = store.load_config()?;
            let registry = build_synced_registry(&cfg);
            let spec = registry
                .get(&account.provider_id)
                .or_else(|| synthesize_spec_for_account(&account))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "unable to resolve provider specification for '{}'",
                        account.provider_id
                    )
                })?;

            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .user_agent(format!("ultimate-router/{}", env!("CARGO_PKG_VERSION")))
                .build()?;

            let result = test_provider_connection(&client, &spec, &account).await;

            println!("Provider Test: {} (account '{}')", spec.name, account.id);
            println!("  Result  : {}", if result.ok { "OK" } else { "FAILED" });
            if let Some(code) = result.status_code {
                println!("  HTTP    : {code}");
            }
            println!("  Latency : {}ms", result.latency_ms);
            println!("  Message : {}", result.message);
            if !result.discovered_models.is_empty() {
                println!("  Models  : {} discovered", result.discovered_models.len());
                for m in result.discovered_models.iter().take(10) {
                    println!("    - {m}");
                }
            }

            if !result.ok {
                bail!("provider connectivity probe failed: {}", result.message);
            }
            Ok(())
        }

        ProvidersCommand::Discover { import, no_probe } => {
            let client = local_http_client(Duration::from_secs(2));
            let discovered = LocalCredentialDiscovery::discover_all(&client, !no_probe).await;

            if discovered.is_empty() {
                println!("No local provider credentials or local LLM servers discovered.");
                return Ok(());
            }

            println!("Discovered {} local provider source(s):", discovered.len());
            println!(
                "{:<22} {:<24} {:<26} {:<16} MODELS",
                "PROVIDER", "NAME", "SOURCE", "CREDENTIAL"
            );
            println!("{}", "-".repeat(102));
            for item in &discovered {
                let cred = item
                    .masked_api_key()
                    .or_else(|| item.base_url_override.clone())
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "{:<22} {:<24} {:<26} {:<16} {}",
                    truncate(&item.provider_id, 21),
                    truncate(&item.provider_name, 23),
                    truncate(&item.source_detail, 25),
                    truncate(&cred, 15),
                    item.discovered_models.len()
                );
            }

            if import {
                let store = open_storage()?;
                let mut imported_count = 0usize;
                for item in &discovered {
                    let acc = item.to_account_config();
                    store.upsert_provider_account(&acc)?;
                    imported_count += 1;
                }
                println!("\nImported {imported_count} discovered provider account(s) into SQLite.");
            } else {
                println!(
                    "\nRun `ur providers discover --import` to save these into Ultimate Router."
                );
            }
            Ok(())
        }

        ProvidersCommand::Oauth {
            provider_id,
            redirect_uri,
            device,
            poll,
        } => {
            let registry = ProviderRegistry::global();
            let spec = registry
                .get(&provider_id)
                .ok_or_else(|| anyhow::anyhow!("provider '{provider_id}' not found in catalog"))?;

            let use_device = (device && spec.supports_device_code())
                || OAuthLoginFlow::for_provider(spec).is_some_and(OAuthLoginFlow::uses_polling);

            if use_device {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .user_agent(format!("ultimate-router/{}", env!("CARGO_PKG_VERSION")))
                    .build()?;
                let device_resp = start_device_code_flow(&client, spec).await?;
                println!("Browser sign-in with polling — {} ({})", spec.name, spec.id);
                println!("  Verification URL : {}", device_resp.verification_uri);
                if !device_resp.user_code.is_empty() {
                    println!("  User Code        : {}", device_resp.user_code);
                }
                if let Some(ref complete) = device_resp.verification_uri_complete {
                    println!("  Direct URL       : {complete}");
                }
                println!(
                    "  Expires In       : {}s (poll interval {}s)",
                    device_resp.expires_in, device_resp.interval
                );

                if poll {
                    println!("\nWaiting for browser authorization...");
                    let token = poll_device_code_token(&client, spec, &device_resp).await?;
                    let store = open_storage()?;
                    let mut acc = ProviderAccountConfig {
                        id: format!("{}-oauth", spec.id),
                        provider_id: spec.id.clone(),
                        label: format!("{} (OAuth)", spec.name),
                        enabled: true,
                        ..ProviderAccountConfig::default()
                    };
                    apply_token_to_account(&mut acc, &token);
                    store.upsert_provider_account(&acc)?;
                    println!("Saved OAuth account '{}' into encrypted storage.", acc.id);
                } else {
                    println!(
                        "\nRe-run with `--poll` to wait for token issuance and save automatically."
                    );
                }
                return Ok(());
            }

            if spec.supports_oauth_pkce() {
                let redirect = redirect_uri
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| default_redirect_uri(spec));
                if poll {
                    if OAuthLoginFlow::for_provider(spec) != Some(OAuthLoginFlow::Browser) {
                        bail!("{} has no configured browser sign-in flow", spec.name);
                    }
                    let client = reqwest::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .build()?;
                    let token = ur_gateway::oauth::browser_login(&client, spec, &redirect, |url| {
                        println!("Open this URL to sign in to {}:\n{url}", spec.name);
                    })
                    .await?;
                    let store = open_storage()?;
                    let id = format!("{}-oauth", spec.id);
                    let mut account =
                        store
                            .get_provider_account(&id)?
                            .unwrap_or_else(|| ProviderAccountConfig {
                                id,
                                provider_id: spec.id.clone(),
                                label: format!("{} (OAuth)", spec.name),
                                enabled: true,
                                ..Default::default()
                            });
                    if account.provider_id != spec.id {
                        bail!("OAuth account ID already belongs to another provider");
                    }
                    account.oauth_refresh_token = None;
                    account.oauth_expires_at = None;
                    apply_token_to_account(&mut account, &token);
                    store.upsert_provider_account(&account)?;
                    println!(
                        "Saved OAuth account '{}' into encrypted storage.",
                        account.id
                    );
                    return Ok(());
                }
                let pkce = build_pkce_authorize_url(spec, &redirect)?;
                println!(
                    "Preview only: run with --poll to receive the callback and save the account."
                );

                println!(
                    "OAuth 2.0 PKCE (RFC 7636 S256) — {} ({})",
                    spec.name, spec.id
                );
                println!("  Redirect URI  : {redirect}");
                println!("  State         : {}", pkce.state);
                println!("  Challenge     : {}", pkce.challenge);
                println!("  Authorize URL :\n    {}", pkce.authorize_url);
                if spec.supports_device_code() {
                    println!("\nTip: This provider also supports Device Code flow via `--device`.");
                }
                return Ok(());
            }

            let oauth_ids: Vec<&str> = registry
                .oauth_providers()
                .into_iter()
                .take(10)
                .map(|s| s.id.as_str())
                .collect();
            bail!(
                "provider '{}' does not support OAuth 2.0 PKCE or Device Code flows.\nOAuth-capable providers include: {}",
                spec.id,
                oauth_ids.join(", ")
            );
        }
    }
}

// ── Models & Scenario Routing (`ur models ...`) ────────────────────────────────

fn cmd_models(command: ModelsCommand) -> Result<()> {
    match command {
        ModelsCommand::List {
            provider,
            search,
            configured,
            limit,
        } => {
            let cfg = load_config_or_default()?;
            let registry = build_synced_registry(&cfg);
            let search_l = search
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let provider_canon = provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| {
                    registry
                        .get(p)
                        .map(|s| s.id)
                        .unwrap_or_else(|| p.to_ascii_lowercase())
                });

            let mut rows: Vec<(String, String, String, bool)> = Vec::new();
            let mut seen = HashSet::new();

            if configured {
                for combo in &cfg.combos {
                    if !combo.enabled || provider_canon.is_some() {
                        continue;
                    }
                    if !search_l.is_empty() && !combo.name.to_ascii_lowercase().contains(&search_l)
                    {
                        continue;
                    }
                    if seen.insert(format!("combo:{}", combo.name)) {
                        rows.push((
                            "combo".to_string(),
                            combo.name.clone(),
                            combo.strategy.as_str().to_string(),
                            false,
                        ));
                    }
                }
                for acc in &cfg.providers {
                    if !acc.enabled {
                        continue;
                    }
                    let canon = registry
                        .get(&acc.provider_id)
                        .map(|s| s.id)
                        .unwrap_or_else(|| acc.provider_id.clone());
                    if let Some(ref pf) = provider_canon
                        && !canon.eq_ignore_ascii_case(pf)
                    {
                        continue;
                    }
                    let spec = registry.get(&acc.provider_id);
                    let wire = acc
                        .wire_format_override
                        .or_else(|| spec.as_ref().map(|s| s.wire_format))
                        .unwrap_or(WireFormat::OpenAiChat);
                    let free = spec.as_ref().is_some_and(|s| s.free_tier);
                    let mut models = acc.models.clone();
                    if let Some(ref s) = spec {
                        models.extend(s.default_models.clone());
                    }
                    for m in models {
                        if !search_l.is_empty()
                            && !m.to_ascii_lowercase().contains(&search_l)
                            && !canon.to_ascii_lowercase().contains(&search_l)
                        {
                            continue;
                        }
                        if seen.insert(format!("{canon}:{m}")) {
                            rows.push((canon.clone(), m, wire.as_str().to_string(), free));
                        }
                    }
                }
            } else {
                for entry in registry.all_models() {
                    if let Some(ref pf) = provider_canon
                        && !entry.provider_id.eq_ignore_ascii_case(pf)
                    {
                        continue;
                    }
                    if !search_l.is_empty()
                        && !entry.model_id.to_ascii_lowercase().contains(&search_l)
                        && !entry.provider_id.to_ascii_lowercase().contains(&search_l)
                    {
                        continue;
                    }
                    if seen.insert(format!("{}:{}", entry.provider_id, entry.model_id)) {
                        rows.push((
                            entry.provider_id,
                            entry.model_id,
                            entry.wire_format.as_str().to_string(),
                            entry.free_tier,
                        ));
                    }
                }
            }

            let total = rows.len();
            rows.truncate(limit);

            println!("Models (showing {} of {}):", rows.len(), total);
            println!(
                "{:<24} {:<42} {:<18} {:<5} PRICING ($/1M IN/OUT)",
                "PROVIDER", "MODEL", "WIRE", "FREE"
            );
            println!("{}", "-".repeat(114));
            for (prov, model, wire, free) in &rows {
                let p = lookup_model_pricing(model);
                let pricing = if p.input_per_million == 0.0 && p.output_per_million == 0.0 {
                    "free / unknown".to_string()
                } else {
                    format!("${:.2} / ${:.2}", p.input_per_million, p.output_per_million)
                };
                println!(
                    "{:<24} {:<42} {:<18} {:<5} {}",
                    truncate(prov, 23),
                    truncate(model, 41),
                    truncate(wire, 17),
                    if *free { "yes" } else { "-" },
                    pricing
                );
            }
            Ok(())
        }

        ModelsCommand::Route { scenario, target } => {
            let store = open_storage()?;
            let mut cfg = store.load_config()?;
            let normalized = scenario.trim().to_ascii_lowercase().replace('_', "-");
            let trimmed_target = target.trim();
            let value = if trimmed_target.eq_ignore_ascii_case("none")
                || trimmed_target == "-"
                || trimmed_target.is_empty()
            {
                None
            } else {
                Some(trimmed_target.to_string())
            };

            let canonical_scenario = match normalized.as_str() {
                "default" => {
                    cfg.scenarios.default = value.clone();
                    "default"
                }
                "background" => {
                    cfg.scenarios.background = value.clone();
                    "background"
                }
                "think" | "thinking" | "reasoning" => {
                    cfg.scenarios.think = value.clone();
                    "think"
                }
                "long-context" | "longcontext" => {
                    cfg.scenarios.long_context = value.clone();
                    "long-context"
                }
                "web-search" | "websearch" => {
                    cfg.scenarios.web_search = value.clone();
                    "web-search"
                }
                "image" | "vision" => {
                    cfg.scenarios.image = value.clone();
                    "image"
                }
                _ => {
                    bail!(
                        "unknown scenario '{scenario}'. Valid scenarios: default, background, think, long-context, web-search, image"
                    );
                }
            };

            store.save_config(&cfg, None)?;
            match value {
                Some(t) => println!("Updated scenario '{canonical_scenario}' -> {t}"),
                None => println!("Cleared scenario '{canonical_scenario}'."),
            }
            Ok(())
        }

        ModelsCommand::Scenarios => {
            let cfg = load_config_or_default()?;
            let s = &cfg.scenarios;
            println!("Active Scenario Routing Table:");
            println!(
                "  {:<18} {}",
                "default",
                s.default.as_deref().unwrap_or("<not set>")
            );
            println!(
                "  {:<18} {}",
                "background",
                s.background.as_deref().unwrap_or("<not set>")
            );
            println!(
                "  {:<18} {}",
                "think",
                s.think.as_deref().unwrap_or("<not set>")
            );
            println!(
                "  {:<18} {} (threshold: {} tokens)",
                "long-context",
                s.long_context.as_deref().unwrap_or("<not set>"),
                s.long_context_threshold
            );
            println!(
                "  {:<18} {}",
                "web-search",
                s.web_search.as_deref().unwrap_or("<not set>")
            );
            println!(
                "  {:<18} {}",
                "image",
                s.image.as_deref().unwrap_or("<not set>")
            );
            println!(
                "  {:<18} {}",
                "subagent-tag",
                if s.subagent_tag_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            if let Some(ref custom) = s.custom_router_path {
                println!("  {:<18} {custom}", "custom-router");
            }
            Ok(())
        }
    }
}

// ── Combos (`ur combos ...`) ───────────────────────────────────────────────────

fn cmd_combos(command: CombosCommand) -> Result<()> {
    match command {
        CombosCommand::List => {
            let store = open_storage()?;
            let combos = store.list_combos()?;
            if combos.is_empty() {
                println!(
                    "No combos configured. Create one with `ur combos create <name> --strategy <strategy> --targets <csv>`."
                );
                return Ok(());
            }
            println!("Configured Combos ({}):", combos.len());
            println!(
                "{:<22} {:<18} {:<8} {:<7} MEMBERS",
                "NAME", "STRATEGY", "ENABLED", "TARGETS"
            );
            println!("{}", "-".repeat(100));
            for c in &combos {
                let members: Vec<&str> = c.targets.iter().map(|t| t.target.as_str()).collect();
                let suffix = c
                    .judge_model
                    .as_deref()
                    .map(|j| format!(" [judge: {j}]"))
                    .unwrap_or_default();
                println!(
                    "{:<22} {:<18} {:<8} {:<7} {}{}",
                    truncate(&c.name, 21),
                    truncate(c.strategy.as_str(), 17),
                    if c.enabled { "yes" } else { "no" },
                    c.targets.len(),
                    members.join(" -> "),
                    suffix
                );
            }
            Ok(())
        }

        CombosCommand::Create {
            name,
            strategy,
            targets,
            judge,
        } => {
            let parsed_strategy =
                ComboStrategy::from_str(&strategy).map_err(|e| anyhow::anyhow!("{e}"))?;
            let target_specs = parse_combo_targets(&targets);
            if target_specs.is_empty() {
                bail!("--targets must specify at least one target");
            }

            let store = open_storage()?;
            let existing_id = store
                .get_combo_by_name(&name)?
                .map(|c| c.id)
                .unwrap_or_else(|| slugify_id(&name, "combo"));

            let combo_targets: Vec<ComboTarget> = target_specs
                .into_iter()
                .enumerate()
                .map(|(idx, t)| ComboTarget {
                    target: t,
                    account_id: None,
                    model: None,
                    weight: 1,
                    priority: ((idx as i32) + 1) * 10,
                    enabled: true,
                    role: None,
                })
                .collect();

            let combo = ComboConfig {
                id: existing_id,
                name: name.clone(),
                strategy: parsed_strategy,
                targets: combo_targets,
                judge_model: judge
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                sticky_limit: 0,
                max_retries: 3,
                enabled: true,
            };

            store.upsert_combo(&combo)?;
            println!(
                "Saved combo '{}' (id={}, strategy={}, {} target(s)).",
                combo.name,
                combo.id,
                combo.strategy,
                combo.targets.len()
            );
            Ok(())
        }

        CombosCommand::Delete { name_or_id } => {
            let store = open_storage()?;
            let target_id = if store.get_combo(&name_or_id)?.is_some() {
                name_or_id.clone()
            } else if let Some(by_name) = store.get_combo_by_name(&name_or_id)? {
                by_name.id
            } else {
                bail!("combo '{name_or_id}' not found");
            };

            store.delete_combo(&target_id)?;
            println!("Deleted combo '{name_or_id}' (id={target_id}).");
            Ok(())
        }
    }
}

/// Split `--targets` smartly, supporting both comma-separated `provider/model` targets
/// and semicolon-separated or single `provider,model` CCR targets.
pub fn parse_combo_targets(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.contains(';') {
        return trimmed
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
    }

    let parts: Vec<&str> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    // Detect single CCR `provider,model` pair (e.g. `anthropic,claude-sonnet-4-6`)
    if parts.len() == 2
        && !parts[0].contains('/')
        && !parts[1].contains('/')
        && ProviderRegistry::global().get(parts[0]).is_some()
        && ProviderRegistry::global().get(parts[1]).is_none()
    {
        return vec![format!("{},{}", parts[0], parts[1])];
    }

    parts.into_iter().map(ToString::to_string).collect()
}

// ── Rules & Simulation (`ur rules ...`) ────────────────────────────────────────

fn cmd_rules(command: RulesCommand) -> Result<()> {
    match command {
        RulesCommand::List => {
            let store = open_storage()?;
            let rules = store.list_routing_rules()?;
            if rules.is_empty() {
                println!(
                    "No routing rules configured. Add one with `ur rules add <name> --prefix <prefix> --target <target>`."
                );
                return Ok(());
            }
            println!("Routing Rules ({}):", rules.len());
            println!(
                "{:<22} {:<5} {:<8} {:<20} {:<14} {:<18} TARGET",
                "ID", "PRIO", "ENABLED", "NAME", "KIND", "MATCH"
            );
            println!("{}", "-".repeat(110));
            for r in &rules {
                let match_desc = match r.match_kind {
                    RuleMatchKind::ModelPrefix => {
                        r.model_prefix.clone().unwrap_or_else(|| "*".to_string())
                    }
                    RuleMatchKind::Condition => format!("{} cond(s)", r.conditions.len()),
                    RuleMatchKind::Script => r
                        .script
                        .as_deref()
                        .map(|s| truncate(s, 17))
                        .unwrap_or_else(|| "<script>".to_string()),
                };
                println!(
                    "{:<22} {:<5} {:<8} {:<20} {:<14} {:<18} {}",
                    truncate(&r.id, 21),
                    r.priority,
                    if r.enabled { "yes" } else { "no" },
                    truncate(&r.name, 19),
                    format!("{:?}", r.match_kind),
                    truncate(&match_desc, 17),
                    r.target
                );
            }
            Ok(())
        }

        RulesCommand::Add {
            name,
            prefix,
            target,
            priority,
        } => {
            let store = open_storage()?;
            let id = format!(
                "{}-{}",
                slugify_id(&name, "rule"),
                &Uuid::new_v4().simple().to_string()[..6]
            );
            let rule = RoutingRule {
                id: id.clone(),
                name: name.clone(),
                enabled: true,
                priority,
                match_kind: RuleMatchKind::ModelPrefix,
                conditions: Vec::new(),
                model_prefix: Some(prefix.clone()),
                script: None,
                target: target.clone(),
                fallback_targets: Vec::new(),
                rewrite_ops: Vec::new(),
            };
            store.upsert_routing_rule(&rule)?;
            println!(
                "Added routing rule '{}' (id={}, priority={}, prefix='{}' -> '{}').",
                name, id, priority, prefix, target
            );
            Ok(())
        }

        RulesCommand::Delete { id } => {
            let store = open_storage()?;
            if store.delete_routing_rule(&id)? {
                println!("Deleted routing rule '{id}'.");
                Ok(())
            } else {
                bail!("routing rule '{id}' not found");
            }
        }

        RulesCommand::Simulate(args) => {
            let cfg = load_config_or_default()?;
            let prompt = args.prompt.unwrap_or_default();
            let estimated_tokens = args.tokens.unwrap_or_else(|| estimate_text_tokens(&prompt));

            let input = RouteInput {
                model: args.model.clone(),
                client_format: WireFormat::OpenAiChat,
                estimated_tokens,
                has_images: args.images,
                has_tools: args.tools,
                has_thinking: args.thinking,
                prompt_preview: prompt,
                profile_name: args.profile,
                headers: HashMap::new(),
                ..RouteInput::default()
            };

            let engine = RoutingEngine::new(cfg.resilience.clone());
            let decision = engine.simulate(&input, &cfg);

            if args.json {
                println!("{}", serde_json::to_string_pretty(&decision)?);
                return Ok(());
            }

            let primary = decision.candidates.first();
            println!("Route Simulation:");
            println!("  Requested Model  : {}", args.model);
            println!("  Estimated Tokens : {estimated_tokens}");
            println!("  Scenario         : {}", decision.scenario);
            if let Some(ref rule) = decision.matched_rule {
                println!("  Matched Rule     : {rule}");
            }
            if let Some(ref combo) = decision.combo_name {
                println!("  Matched Combo    : {combo}");
            }
            println!("  Execution Mode   : {:?}", decision.execution_mode);
            if let Some(ref thinking) = decision.thinking {
                let mut parts = vec![format!("level={}", thinking.level)];
                if let Some(budget) = thinking.budget_tokens {
                    parts.push(format!("budget={budget}"));
                }
                if !thinking.raw_suffix.is_empty() {
                    parts.push(format!("suffix=({})", thinking.raw_suffix));
                }
                println!("  Thinking         : {}", parts.join(", "));
            }
            if let Some(c) = primary {
                println!("  Target Provider  : {}", c.provider_id);
                println!("  Target Model     : {}", c.model);
                if let Some(ref acc_id) = c.account_id {
                    println!("  Selected Account : {acc_id}");
                }
            } else {
                println!("  Target Provider  : <none resolved>");
            }

            if decision.candidates.len() > 1 {
                println!("  Failover Chain ({}):", decision.candidates.len());
                for (i, c) in decision.candidates.iter().enumerate() {
                    let acc = c
                        .account_id
                        .as_deref()
                        .map(|a| format!(" [account={a}]"))
                        .unwrap_or_default();
                    println!("    {}. {}/{}{}", i + 1, c.provider_id, c.model, acc);
                }
            }
            Ok(())
        }
    }
}

// ── Coding Agents (`ur agents ...`) ────────────────────────────────────────────

fn cmd_agents(command: AgentsCommand) -> Result<()> {
    let base_url = resolve_gateway_base_url(None, None);

    match command {
        AgentsCommand::List {
            installed,
            category,
        } => {
            let cat_filter = category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
                .map(AgentCategory::from_str)
                .transpose()
                .map_err(|e| anyhow::anyhow!("{e}"))?;

            let mut detected = detect_installed_agents_for_gateway(&base_url);
            if installed {
                detected.retain(|a| a.installed);
            }
            if let Some(cat) = cat_filter {
                detected.retain(|a| a.category == cat);
            }

            let spec_map: HashMap<&str, _> = all_agents().iter().map(|s| (s.id, s)).collect();

            println!(
                "Coding Agents ({} shown, {} total catalog):",
                detected.len(),
                ur_agents::AGENT_COUNT
            );
            println!(
                "{:<18} {:<22} {:<16} {:<14} {:<10} {:<8} {:<6} ACP",
                "ID", "NAME", "CATEGORY", "WIRE", "INSTALLED", "ROUTED", "PATCH"
            );
            println!("{}", "-".repeat(106));
            for item in &detected {
                let spec = spec_map.get(item.id.as_str()).copied();
                let wire = spec
                    .map(|s| s.preferred_wire_format.as_str())
                    .unwrap_or("-");
                let patch = if spec.is_some_and(|s| s.supports_auto_patch) {
                    "auto"
                } else {
                    "guide"
                };
                let acp = if spec.is_some_and(|s| s.supports_acp) {
                    "yes"
                } else {
                    "-"
                };
                println!(
                    "{:<18} {:<22} {:<16} {:<14} {:<10} {:<8} {:<6} {}",
                    truncate(&item.id, 17),
                    truncate(&item.name, 21),
                    truncate(item.category.as_str(), 15),
                    truncate(wire, 13),
                    if item.installed { "yes" } else { "-" },
                    if item.pointed_at_router { "yes" } else { "-" },
                    patch,
                    acp
                );
            }
            Ok(())
        }

        AgentsCommand::Detect => {
            let detected = detect_installed_agents_for_gateway(&base_url);
            let installed: Vec<_> = detected.iter().filter(|a| a.installed).collect();
            let routed = installed.iter().filter(|a| a.pointed_at_router).count();

            println!(
                "Agent Scan ({} installed of {}, {} pointed at {base_url}):",
                installed.len(),
                detected.len(),
                routed
            );
            if installed.is_empty() {
                println!("  No supported coding agents detected locally.");
                return Ok(());
            }
            for item in installed {
                let status = if item.pointed_at_router {
                    "ROUTED"
                } else {
                    "NOT ROUTED"
                };
                println!("  - {:<18} ({:<22}) [{}]", item.id, item.name, status);
                if let Some(ref bin) = item.binary_path {
                    println!("      binary : {}", bin.display());
                }
                if let Some(ref app) = item.app_path {
                    println!("      app    : {}", app.display());
                }
                if let Some(ref cfg_path) = item.config_path {
                    println!(
                        "      config : {}{}",
                        cfg_path.display(),
                        if item.config_exists { "" } else { " (missing)" }
                    );
                }
                if let Some(ref url) = item.detected_base_url {
                    println!("      url    : {url}");
                }
            }
            Ok(())
        }

        AgentsCommand::Setup {
            agent_id,
            dry_run,
            model,
        } => {
            let spec = find_agent(&agent_id)
                .ok_or_else(|| anyhow::anyhow!("unknown coding agent '{agent_id}'"))?;
            let cfg = load_config_or_default()?;
            let api_key = effective_client_api_key(&cfg);

            if spec.supports_auto_patch {
                let res =
                    apply_agent_config(spec.id, &base_url, &api_key, model.as_deref(), dry_run)?;
                if res.dry_run {
                    println!(
                        "[DRY RUN] Would {} '{}':",
                        if res.created_new { "create" } else { "update" },
                        res.target_path.display()
                    );
                    println!("{}", res.new_content);
                } else {
                    let verb = if !res.changed {
                        "Already configured"
                    } else if res.created_new {
                        "Created"
                    } else {
                        "Updated"
                    };
                    println!("{verb} {} at '{}'.", spec.name, res.target_path.display());
                    if let Some(ref bak) = res.backup_path {
                        println!("  Backup : {}", bak.display());
                    }
                }
                return Ok(());
            }

            let snippet = generate_agent_snippet(spec.id, &base_url, &api_key, model.as_deref())?;
            println!("Manual setup guide for {} ({}):", spec.name, spec.id);
            println!("\n{}\n", snippet.instructions);
            if !snippet.config_preview.is_empty() {
                println!("{}", snippet.config_preview);
            }
            Ok(())
        }

        AgentsCommand::Env { agent_id, model } => {
            let cfg = load_config_or_default()?;
            let api_key = effective_client_api_key(&cfg);
            let snippet = generate_agent_snippet(&agent_id, &base_url, &api_key, model.as_deref())?;
            if snippet.shell_exports.is_empty() {
                println!(
                    "# No shell environment variables defined for {}",
                    snippet.agent_name
                );
            } else {
                println!("{}", snippet.shell_exports);
            }
            Ok(())
        }
    }
}

// ── Presets (`ur preset ...`) ──────────────────────────────────────────────────

fn cmd_preset(command: PresetCommand) -> Result<()> {
    match command {
        PresetCommand::List => {
            let presets = builtin_presets();
            println!("Built-in Routing Presets ({}):", presets.len());
            println!(
                "{:<24} {:<24} {:<14} {:<7} DESCRIPTION",
                "ID", "NAME", "CATEGORY", "COMBOS"
            );
            println!("{}", "-".repeat(114));
            for p in &presets {
                println!(
                    "{:<24} {:<24} {:<14} {:<7} {}",
                    truncate(&p.id, 23),
                    truncate(&p.name, 23),
                    truncate(&p.category, 13),
                    p.combos.len(),
                    truncate(&p.description, 44)
                );
            }
            Ok(())
        }

        PresetCommand::Apply { preset_id } => {
            let store = open_storage()?;
            let mut cfg = store.load_config()?;
            let applied = apply_preset_to_config(&mut cfg, &preset_id)?;
            store.save_config(&cfg, None)?;

            println!("Applied preset '{}' ({}).", applied.name, applied.id);
            if let Some(ref def) = applied.scenarios.default {
                println!("  default      : {def}");
            }
            if let Some(ref think) = applied.scenarios.think {
                println!("  think        : {think}");
            }
            if let Some(ref bg) = applied.scenarios.background {
                println!("  background   : {bg}");
            }
            if let Some(ref lc) = applied.scenarios.long_context {
                println!("  long-context : {lc}");
            }
            println!(
                "  combos       : {}, rules: {}, token-saver: {}",
                applied.combos.len(),
                applied.rules.len(),
                cfg.resilience.token_saver_mode
            );
            Ok(())
        }
    }
}

// ── Legacy CCR Importer (`ur import-ccr`) ──────────────────────────────────────

fn cmd_import_ccr(path: Option<&Path>) -> Result<()> {
    let target_path = path
        .map(expand_tilde_path)
        .unwrap_or_else(default_ccr_config_path);

    let raw = fs::read_to_string(&target_path).with_context(|| {
        format!(
            "failed to read Claude Code Router config at '{}'",
            target_path.display()
        )
    })?;

    let imported = import_ccr_config(&raw)
        .with_context(|| format!("failed to parse CCR config '{}'", target_path.display()))?;

    let store = open_storage()?;
    let mut merged = store.load_config()?;
    let imported_providers = imported.providers.len();
    let imported_rules = imported.rules.len();

    for acc in imported.providers {
        if let Some(pos) = merged.providers.iter().position(|p| p.id == acc.id) {
            merged.providers[pos] = acc;
        } else {
            merged.providers.push(acc);
        }
    }

    if imported.scenarios.default.is_some() {
        merged.scenarios.default = imported.scenarios.default;
    }
    if imported.scenarios.background.is_some() {
        merged.scenarios.background = imported.scenarios.background;
    }
    if imported.scenarios.think.is_some() {
        merged.scenarios.think = imported.scenarios.think;
    }
    if imported.scenarios.long_context.is_some() {
        merged.scenarios.long_context = imported.scenarios.long_context;
    }
    if imported.scenarios.long_context_threshold != ur_core::DEFAULT_LONG_CONTEXT_THRESHOLD {
        merged.scenarios.long_context_threshold = imported.scenarios.long_context_threshold;
    }
    if imported.scenarios.web_search.is_some() {
        merged.scenarios.web_search = imported.scenarios.web_search;
    }
    if imported.scenarios.image.is_some() {
        merged.scenarios.image = imported.scenarios.image;
    }
    if imported.scenarios.custom_router_path.is_some() {
        merged.scenarios.custom_router_path = imported.scenarios.custom_router_path;
    }

    for rule in imported.rules {
        if let Some(pos) = merged.rules.iter().position(|r| r.id == rule.id) {
            merged.rules[pos] = rule;
        } else {
            merged.rules.push(rule);
        }
    }

    if imported.server.api_key.is_some() {
        merged.server.api_key = imported.server.api_key;
    }
    if imported.server.proxy_url.is_some() {
        merged.server.proxy_url = imported.server.proxy_url;
    }
    if imported.server.api_timeout_ms != ur_core::DEFAULT_API_TIMEOUT_MS {
        merged.server.api_timeout_ms = imported.server.api_timeout_ms;
    }

    store.save_config(&merged, None)?;

    println!(
        "Imported CCR configuration from '{}'.",
        target_path.display()
    );
    println!(
        "  Providers imported : {imported_providers} (total configured: {})",
        merged.providers.len()
    );
    println!("  Rules imported     : {imported_rules}");
    if let Some(ref def) = merged.scenarios.default {
        println!("  Default scenario   : {def}");
    }
    if let Some(ref think) = merged.scenarios.think {
        println!("  Think scenario     : {think}");
    }
    if let Some(ref lc) = merged.scenarios.long_context {
        println!(
            "  Long-context       : {lc} (threshold {})",
            merged.scenarios.long_context_threshold
        );
    }
    println!("  Saved to SQLite    : {}", db_path().display());
    Ok(())
}

// ── Client API Keys (`ur keys ...`) ────────────────────────────────────────────

fn cmd_keys(command: KeysCommand) -> Result<()> {
    match command {
        KeysCommand::List => {
            let store = open_storage()?;
            let keys = store.list_api_keys()?;
            if keys.is_empty() {
                println!(
                    "No client API keys issued. Create one with `ur keys create <name> [--rpm <n>] [--budget <usd>]`."
                );
                return Ok(());
            }
            println!("Client API Keys ({}):", keys.len());
            println!(
                "{:<36} {:<18} {:<12} {:<8} {:<8} {:<10} {:<8} COST",
                "ID", "NAME", "PREFIX", "STATUS", "RPM", "BUDGET", "REQS"
            );
            println!("{}", "-".repeat(114));
            for rec in &keys {
                let p = &rec.policy;
                let status = if p.enabled { "active" } else { "revoked" };
                let rpm = p
                    .rpm_limit
                    .map(|r| r.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let budget = p
                    .daily_budget_usd
                    .map(|b| format!("${b:.2}"))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "{:<36} {:<18} {:<12} {:<8} {:<8} {:<10} {:<8} ${:.4}",
                    p.id,
                    truncate(&p.name, 17),
                    format!("{}...", p.key_prefix),
                    status,
                    rpm,
                    budget,
                    rec.total_requests,
                    rec.total_cost_usd
                );
            }
            Ok(())
        }

        KeysCommand::Create { name, rpm, budget } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                bail!("API key name must not be empty");
            }
            let store = open_storage()?;
            let plaintext = generate_client_api_key();
            let mut policy = ApiKeyPolicy::new_from_secret(trimmed, &plaintext);
            policy.rpm_limit = rpm;
            policy.daily_budget_usd = budget;

            store.upsert_api_key(&policy)?;

            println!("Created client API key '{}':", policy.name);
            println!("  ID     : {}", policy.id);
            println!("  Key    : {plaintext}");
            if let Some(r) = policy.rpm_limit {
                println!("  RPM    : {r} req/min");
            }
            if let Some(b) = policy.daily_budget_usd {
                println!("  Budget : ${b:.2}/day");
            }
            println!("\nSave this key now — only its SHA-256 hash is stored in SQLite.");
            Ok(())
        }

        KeysCommand::Revoke { id, delete } => {
            let store = open_storage()?;
            let keys = store.list_api_keys()?;
            let matched: Vec<_> = keys
                .iter()
                .filter(|k| k.policy.id == id || k.policy.id.starts_with(&id))
                .collect();

            if matched.is_empty() {
                bail!("API key '{id}' not found");
            }
            if matched.len() > 1 {
                bail!(
                    "ambiguous API key prefix '{id}' matched {} keys; provide the full ID",
                    matched.len()
                );
            }

            let target = &matched[0].policy;
            if delete {
                store.delete_api_key(&target.id)?;
                println!("Deleted API key '{}' ({}).", target.name, target.id);
            } else {
                store.set_api_key_enabled(&target.id, false)?;
                println!("Revoked API key '{}' ({}).", target.name, target.id);
            }
            Ok(())
        }
    }
}

// ── Logs & Usage (`ur logs`, `ur usage`) ───────────────────────────────────────

fn cmd_logs(limit: usize, provider: Option<&str>, as_json: bool) -> Result<()> {
    let store = open_storage()?;
    let logs = store.list_request_logs(limit, 0, provider, None)?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&logs)?);
        return Ok(());
    }

    if logs.is_empty() {
        println!("No request logs recorded yet.");
        return Ok(());
    }

    println!("Recent Request Logs ({} shown):", logs.len());
    println!(
        "{:<20} {:<6} {:<16} {:<30} {:<9} {:<9} {:<9} SCENARIO",
        "TIMESTAMP", "HTTP", "PROVIDER", "MODEL", "LATENCY", "TOKENS", "COST"
    );
    println!("{}", "-".repeat(114));
    for entry in &logs {
        let ts = entry.timestamp.format("%Y-%m-%d %H:%M:%S");
        let model = if !entry.resolved_model.is_empty() {
            &entry.resolved_model
        } else {
            &entry.requested_model
        };
        println!(
            "{:<20} {:<6} {:<16} {:<30} {:<9} {:<9} ${:<8.4} {}",
            ts,
            entry.status_code,
            truncate(&entry.provider_id, 15),
            truncate(model, 29),
            format!("{}ms", entry.latency_ms),
            entry.usage.effective_total(),
            entry.cost_usd,
            entry.scenario.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

fn cmd_usage(days: u32, as_json: bool) -> Result<()> {
    let store = open_storage()?;
    let summary = store.get_usage_summary(days)?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }

    println!(
        "Usage Summary (last {days} day(s): {} .. {}):",
        summary.period_start.format("%Y-%m-%d"),
        summary.period_end.format("%Y-%m-%d")
    );
    println!(
        "  Requests : {} total ({} ok, {} failed)",
        summary.total_requests, summary.successful_requests, summary.failed_requests
    );
    println!(
        "  Tokens   : {} total ({} in, {} out, {} cache_read, {} reasoning)",
        summary.total_tokens,
        summary.total_input_tokens,
        summary.total_output_tokens,
        summary.total_cache_read_tokens,
        summary.total_reasoning_tokens
    );
    println!("  Est. Cost: ${:.4}", summary.total_cost_usd);
    println!("  Avg Lat  : {:.1}ms", summary.avg_latency_ms);

    if !summary.by_provider.is_empty() {
        println!("\nBy Provider:");
        println!(
            "  {:<22} {:<10} {:<8} {:<12} {:<10} AVG LAT",
            "PROVIDER", "REQUESTS", "ERRORS", "TOKENS", "COST"
        );
        for (pid, p) in &summary.by_provider {
            println!(
                "  {:<22} {:<10} {:<8} {:<12} ${:<9.4} {:.1}ms",
                truncate(pid, 21),
                p.requests,
                p.errors,
                p.total_tokens,
                p.cost_usd,
                p.avg_latency_ms
            );
        }
    }

    if !summary.by_model.is_empty() {
        println!("\nTop Models:");
        println!(
            "  {:<36} {:<10} {:<12} {:<10} AVG LAT",
            "MODEL", "REQUESTS", "TOKENS", "COST"
        );
        for (model, m) in summary.by_model.iter().take(15) {
            println!(
                "  {:<36} {:<10} {:<12} ${:<9.4} {:.1}ms",
                truncate(model, 35),
                m.requests,
                m.total_tokens,
                m.cost_usd,
                m.avg_latency_ms
            );
        }
    }
    Ok(())
}

// ── Claude Code Statusline (`ur statusline`) ───────────────────────────────────

async fn cmd_statusline(plain: bool) -> Result<()> {
    let stdin_json = read_optional_stdin()?;

    // Fast 150ms probe of the local gateway status so Claude Code statusline never stalls
    let base_url = resolve_gateway_base_url(None, None);
    let router_json = fetch_statusline_router_json(&base_url).await;

    let opts = if plain {
        StatuslineOptions::plain()
    } else {
        StatuslineOptions::default()
    };

    let line = render_statusline_from_json(stdin_json.as_deref(), router_json.as_deref(), &opts)?;
    println!("{line}");
    Ok(())
}

async fn fetch_statusline_router_json(base_url: &str) -> Option<String> {
    let client = local_http_client(Duration::from_millis(150));
    let url = format!("{}/api/v1/status", base_url.trim_end_matches('/'));
    let resp = tokio::time::timeout(Duration::from_millis(150), client.get(&url).send())
        .await
        .ok()?
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = tokio::time::timeout(Duration::from_millis(100), resp.text())
        .await
        .ok()?
        .ok()?;
    let trimmed = body.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_optional_stdin() -> Result<Option<String>> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Ok(None);
    }
    let mut buf = String::new();
    stdin
        .lock()
        .read_to_string(&mut buf)
        .context("failed to read statusline JSON from stdin")?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

// ── Shared Helpers ─────────────────────────────────────────────────────────────

fn open_storage() -> Result<Storage> {
    let path = db_path();
    Storage::open(&path)
        .with_context(|| format!("failed to open SQLite storage at '{}'", path.display()))
}

fn load_config_or_default() -> Result<UltimateConfig> {
    let path = db_path();
    if !path.exists() {
        return Ok(UltimateConfig::default());
    }
    let store = Storage::open(&path)
        .with_context(|| format!("failed to open SQLite storage at '{}'", path.display()))?;
    store
        .load_config()
        .context("failed to load configuration from SQLite")
}

fn build_synced_registry(cfg: &UltimateConfig) -> DynamicProviderRegistry {
    let registry = DynamicProviderRegistry::new();
    for acc in &cfg.providers {
        if registry.get(&acc.provider_id).is_none()
            && let Some(spec) = synthesize_spec_for_account(acc)
        {
            registry.register_custom(spec);
        }
    }
    registry
}

fn synthesize_spec_for_account(acc: &ProviderAccountConfig) -> Option<ProviderSpec> {
    let base_url = acc
        .base_url_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if let Some(inferred) = infer_custom_provider_spec(
        &acc.provider_id,
        base_url,
        acc.wire_format_override,
        acc.models.clone(),
    ) {
        return Some(inferred);
    }
    let wire_format = acc.wire_format_override.unwrap_or(WireFormat::OpenAiChat);
    Some(ProviderSpec {
        id: acc.provider_id.clone(),
        name: if acc.label.trim().is_empty() {
            acc.provider_id.clone()
        } else {
            acc.label.clone()
        },
        aliases: Vec::new(),
        category: ProviderCategory::Custom,
        auth_kind: if acc.api_key.is_some() {
            AuthKind::Bearer
        } else {
            AuthKind::NoAuth
        },
        wire_format,
        base_url: base_url.to_string(),
        models_url: None,
        default_models: acc.models.clone(),
        capabilities: Vec::new(),
        auth_header: acc.api_key.as_ref().map(|_| "Authorization".to_string()),
        extra_headers: acc.extra_headers.clone(),
        oauth: None,
        icon_slug: "custom".to_string(),
        website: None,
        sources: vec!["custom".to_string()],
        free_tier: false,
        description: format!("Custom provider '{}'", acc.provider_id),
    })
}

fn find_account_flexible(
    store: &Storage,
    account_or_provider: &str,
) -> Result<ProviderAccountConfig> {
    if let Some(exact) = store.get_provider_account(account_or_provider)? {
        return Ok(exact);
    }
    let by_provider = store.list_provider_accounts_by_provider(account_or_provider)?;
    if by_provider.len() == 1 {
        return Ok(by_provider.into_iter().next().unwrap());
    }
    if by_provider.len() > 1 {
        let ids: Vec<String> = by_provider.into_iter().map(|a| a.id).collect();
        bail!(
            "multiple accounts configured for provider '{account_or_provider}': {}. Specify an exact account ID.",
            ids.join(", ")
        );
    }
    bail!("provider account '{account_or_provider}' not found");
}

fn resolve_profile(
    config: &UltimateConfig,
    profile_name: Option<&str>,
) -> Result<Option<ProfileConfig>> {
    let Some(raw) = profile_name.map(str::trim).filter(|s| !s.is_empty()) else {
        if let Some(ref active_id) = config.active_profile_id {
            return Ok(config.profiles.iter().find(|p| p.id == *active_id).cloned());
        }
        return Ok(None);
    };

    let found = config
        .profiles
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(raw) || p.name.eq_ignore_ascii_case(raw))
        .cloned();

    match found {
        Some(p) => Ok(Some(p)),
        None => bail!("routing profile '{raw}' not found in configuration"),
    }
}

fn effective_client_api_key(config: &UltimateConfig) -> String {
    config
        .server
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ur-local-key")
        .to_string()
}

fn generate_client_api_key() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    format!("ur-sk-{}", hex::encode(bytes))
}

fn default_ccr_config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude-code-router")
        .join("config.json")
}

fn expand_tilde_path(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str()
        && let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    path.to_path_buf()
}

fn slugify_id(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else if max_chars <= 3 {
        s.chars().take(max_chars).collect()
    } else {
        let mut out: String = s.chars().take(max_chars - 3).collect();
        out.push_str("...");
        out
    }
}

/// Helper verifying JSON serialization of gateway URL helpers (used in unit tests).
pub fn gateway_endpoints_json(host: &str, port: u16) -> Value {
    let base = base_url_for(host, port);
    json!({
        "base": base,
        "ui": format!("{base}/ui"),
        "mcp": format!("{base}/mcp"),
        "health": format!("{base}/health"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_combo_targets_handles_slash_semicolon_and_single_ccr_pair() {
        assert_eq!(
            parse_combo_targets("anthropic/claude-opus-4-6,openai/gpt-5"),
            vec!["anthropic/claude-opus-4-6", "openai/gpt-5"]
        );
        assert_eq!(
            parse_combo_targets("anthropic,claude-sonnet-4-6"),
            vec!["anthropic,claude-sonnet-4-6"]
        );
        assert_eq!(
            parse_combo_targets("anthropic,claude-opus-4-6;deepseek,deepseek-reasoner"),
            vec!["anthropic,claude-opus-4-6", "deepseek,deepseek-reasoner"]
        );
    }

    #[test]
    fn build_claude_code_env_sets_all_required_vars() {
        let mut cfg = UltimateConfig::default();
        cfg.server.api_key = Some("sk-master-123".to_string());
        cfg.server.api_timeout_ms = 450_000;

        let env = build_claude_code_env(
            "http://127.0.0.1:3456",
            &cfg,
            None,
            Some("anthropic,claude-opus-4-6(high)"),
        );
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456")
        );
        assert_eq!(
            env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some("sk-master-123")
        );
        assert_eq!(
            env.get("API_TIMEOUT_MS").map(String::as_str),
            Some("450000")
        );
        assert_eq!(
            env.get("CLAUDE_CODE_USE_BEDROCK").map(String::as_str),
            Some("0")
        );
        assert_eq!(
            env.get("ANTHROPIC_MODEL").map(String::as_str),
            Some("anthropic,claude-opus-4-6(high)")
        );
    }
}
