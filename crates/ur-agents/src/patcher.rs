//! Safe, atomic, backup-preserving configuration generator & patcher for coding agents.
//!
//! Provides:
//! - [`build_agent_env`] for launching `ur code`, `ur run <agent>`, or shell exports.
//! - [`generate_agent_snippet`] for live previews, copy-paste shell exports, and manual setup guides.
//! - [`apply_agent_config`] / [`apply_agent_config_in_home`] for atomic, `.ur.bak`-backed patching
//!   across JSON, TOML, and YAML agent configs with `dry_run` preview support.
//! - [`restore_agent_backup`] / [`restore_agent_backup_in_home`] for clean rollback.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ur_core::{UrError, UrResult};

use crate::catalog::{AgentSpec, find_agent};
use crate::detect::resolve_agent_config_path;

/// Default placeholder API key used when a caller passes an empty key string.
const DEFAULT_LOCAL_API_KEY: &str = "ur-local-key";

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Format of an agent's configuration file or setup snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfigFormat {
    Json,
    Toml,
    Yaml,
    Env,
    ManualGuide,
}

/// Generated copy-paste configuration preview and shell environment snippet for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfigSnippet {
    pub agent_id: String,
    pub agent_name: String,
    pub format: ConfigFormat,
    pub target_path: Option<String>,
    pub shell_exports: String,
    pub launch_command: Option<String>,
    pub config_preview: String,
    pub env_vars: BTreeMap<String, String>,
    pub instructions: String,
}

/// Result of patching (or dry-run previewing) an agent's local configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchResult {
    pub agent_id: String,
    pub target_path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub dry_run: bool,
    pub created_new: bool,
    pub changed: bool,
    pub format: ConfigFormat,
    pub previous_content: Option<String>,
    pub new_content: String,
}

/// Normalized gateway endpoints derived from a single Ultimate Router base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedEndpoints {
    root: String,
    anthropic: String,
    openai: String,
    gemini: String,
    api_key: String,
}

impl NormalizedEndpoints {
    fn from_inputs(base_url: &str, api_key: &str) -> Self {
        let root = normalize_root_url(base_url);
        let openai = format!("{root}/v1");
        let gemini = format!("{root}/v1beta");
        let resolved_key = if api_key.trim().is_empty() {
            DEFAULT_LOCAL_API_KEY.to_string()
        } else {
            api_key.trim().to_string()
        };
        Self {
            anthropic: root.clone(),
            root,
            openai,
            gemini,
            api_key: resolved_key,
        }
    }

    fn expand_placeholders(&self, template: &str, model: Option<&str>) -> String {
        let mut out = template
            .replace("{anthropic_base_url}", &self.anthropic)
            .replace("{openai_base_url}", &self.openai)
            .replace("{gemini_base_url}", &self.gemini)
            .replace("{base_url}", &self.root)
            .replace("{api_key}", &self.api_key);
        if let Some(m) = model {
            out = out.replace("{model}", m);
        }
        out
    }
}

/// Normalize a gateway base URL to its clean root without trailing `/`, `/v1`, or `/v1beta`.
pub fn normalize_root_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/v1beta")
        .or_else(|| trimmed.strip_suffix("/v1"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.is_empty() {
        format!("http://{}:{}", ur_core::DEFAULT_HOST, ur_core::DEFAULT_PORT)
    } else {
        stripped.to_string()
    }
}

/// Build the exact environment variable map needed to launch an agent through Ultimate Router.
///
/// Environment variables whose template references `{model}` are included only when
/// `model_override` is `Some` and non-empty so scenario-based routing remains active by default.
pub fn build_agent_env(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    model_override: Option<&str>,
) -> BTreeMap<String, String> {
    let Some(spec) = find_agent(agent_id) else {
        return BTreeMap::new();
    };
    let endpoints = NormalizedEndpoints::from_inputs(base_url, api_key);
    let clean_model = model_override.map(str::trim).filter(|m| !m.is_empty());

    let mut env = BTreeMap::new();
    for (key, value_template) in &spec.env_vars {
        if value_template.contains("{model}") && clean_model.is_none() {
            continue;
        }
        let expanded = endpoints.expand_placeholders(value_template, clean_model);
        env.insert((*key).to_string(), expanded);
    }
    env
}

/// Generate shell exports, launch command, config preview, and setup instructions for an agent.
pub fn generate_agent_snippet(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    model: Option<&str>,
) -> UrResult<AgentConfigSnippet> {
    let spec = find_agent(agent_id)
        .ok_or_else(|| UrError::validation(format!("unknown coding agent: '{agent_id}'")))?;
    let endpoints = NormalizedEndpoints::from_inputs(base_url, api_key);
    let clean_model = model.map(str::trim).filter(|m| !m.is_empty());
    let effective_model = clean_model.unwrap_or_else(|| spec.default_model());

    let env_vars = build_agent_env(spec.id, base_url, api_key, clean_model);
    let shell_exports = format_shell_exports(&env_vars);

    let launch_command = spec.launch_command.map(|cmd| {
        if spec.id == "pi" && clean_model.is_some() {
            return format!(
                "{cmd} --provider ultimate-router --model {}",
                shell_quote(effective_model)
            );
        }
        if env_vars.is_empty() {
            cmd.to_string()
        } else {
            let inline_env = env_vars
                .iter()
                .map(|(k, v)| format!("{k}={}", shell_quote(v)))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{inline_env} {cmd}")
        }
    });

    let (format, config_preview) = if spec.supports_auto_patch {
        render_patched_config(spec, None, &endpoints, clean_model, effective_model)?
    } else {
        let preview =
            render_manual_guide_preview(spec, &endpoints, effective_model, &shell_exports);
        let fmt = if spec.config_path_template.is_none() && !env_vars.is_empty() {
            ConfigFormat::ManualGuide
        } else {
            ConfigFormat::Env
        };
        (fmt, preview)
    };

    let instructions =
        endpoints.expand_placeholders(spec.setup_instructions, Some(effective_model));

    Ok(AgentConfigSnippet {
        agent_id: spec.id.to_string(),
        agent_name: spec.name.to_string(),
        format,
        target_path: spec.config_path_template.map(str::to_string),
        shell_exports,
        launch_command,
        config_preview,
        env_vars,
        instructions,
    })
}

/// Safely patch an agent's configuration file in the current user's home directory.
///
/// Creates a `.ur.bak` backup of any existing file before writing atomically.
/// Pass `dry_run = true` to preview the exact diff without touching the filesystem.
pub fn apply_agent_config(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    model: Option<&str>,
    dry_run: bool,
) -> UrResult<PatchResult> {
    let home_dir = dirs::home_dir()
        .ok_or_else(|| UrError::config("unable to determine user home directory"))?;
    apply_agent_config_in_home(agent_id, base_url, api_key, model, dry_run, &home_dir)
}

/// Safely patch an agent's configuration file relative to an explicit `home_dir`.
///
/// Ideal for isolated testing and per-profile custom home directories.
pub fn apply_agent_config_in_home(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    model: Option<&str>,
    dry_run: bool,
    home_dir: &Path,
) -> UrResult<PatchResult> {
    patch_in_home(
        agent_id,
        base_url,
        api_key,
        model,
        dry_run,
        home_dir,
        &Default::default(),
    )
}

pub fn apply_model_changes(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    target: &str,
    dry_run: bool,
    changes: &crate::ModelChanges,
) -> UrResult<PatchResult> {
    let home =
        dirs::home_dir().ok_or_else(|| UrError::config("Unable to locate home directory"))?;
    patch_in_home(
        agent_id,
        base_url,
        api_key,
        Some(target),
        dry_run,
        &home,
        changes,
    )
}

pub(crate) fn patch_in_home(
    agent_id: &str,
    base_url: &str,
    api_key: &str,
    model: Option<&str>,
    dry_run: bool,
    home_dir: &Path,
    changes: &crate::ModelChanges,
) -> UrResult<PatchResult> {
    let spec = find_agent(agent_id)
        .ok_or_else(|| UrError::validation(format!("unknown coding agent: '{agent_id}'")))?;

    if !spec.supports_auto_patch {
        return Err(UrError::validation(format!(
            "agent '{}' does not support automatic file patching; use generate_agent_snippet() for setup instructions",
            spec.id
        )));
    }

    let target_path = resolve_agent_config_path(spec, home_dir).ok_or_else(|| {
        UrError::config(format!(
            "agent '{}' has no target configuration path defined",
            spec.id
        ))
    })?;

    let endpoints = NormalizedEndpoints::from_inputs(base_url, api_key);
    let clean_model = model.map(str::trim).filter(|m| !m.is_empty());
    let effective_model = clean_model.unwrap_or_else(|| spec.default_model());

    let existed = target_path.exists();
    let previous_content = if existed {
        Some(fs::read_to_string(&target_path).map_err(|e| {
            UrError::storage(format!(
                "failed to read existing config '{}': {e}",
                target_path.display()
            ))
        })?)
    } else {
        None
    };

    // Compose the whole edit in memory, then back up and replace the file once.
    let mut draft = None;
    if !changes.removed.is_empty() {
        let raw = previous_content
            .as_deref()
            .ok_or_else(|| UrError::config("Configuration changed. Rescan the agent."))?;
        draft = Some(crate::model_list::edit_list(agent_id, raw, &changes.removed)?.1);
    }
    for added in changes
        .added
        .iter()
        .filter(|m| m.as_str() != effective_model)
    {
        draft = Some(
            render_patched_config(
                spec,
                draft.as_deref().or(previous_content.as_deref()),
                &endpoints,
                Some(added),
                added,
            )?
            .1,
        );
    }
    let (format, new_content) = render_patched_config(
        spec,
        draft.as_deref().or(previous_content.as_deref()),
        &endpoints,
        clean_model,
        effective_model,
    )?;

    let changed = previous_content.as_deref() != Some(new_content.as_str());
    let bak_path = backup_path_for(&target_path);

    if dry_run {
        return Ok(PatchResult {
            agent_id: spec.id.to_string(),
            target_path,
            backup_path: if existed { Some(bak_path) } else { None },
            dry_run: true,
            created_new: !existed,
            changed,
            format,
            previous_content,
            new_content,
        });
    }

    let backup_created = if existed && changed {
        if let Some(ref orig) = previous_content {
            atomic_write(&bak_path, orig)?;
            Some(bak_path)
        } else {
            None
        }
    } else if existed && bak_path.exists() {
        Some(bak_path)
    } else {
        None
    };

    if changed || !existed {
        atomic_write(&target_path, &new_content)?;
        tracing::info!(
            agent = spec.id,
            path = %target_path.display(),
            backup = ?backup_created,
            created_new = !existed,
            "patched coding agent configuration for Ultimate Router"
        );
    } else {
        tracing::debug!(
            agent = spec.id,
            path = %target_path.display(),
            "coding agent configuration already up to date"
        );
    }

    Ok(PatchResult {
        agent_id: spec.id.to_string(),
        target_path,
        backup_path: backup_created,
        dry_run: false,
        created_new: !existed,
        changed,
        format,
        previous_content,
        new_content,
    })
}

/// Restore an agent's configuration from its `.ur.bak` backup in the user's home directory.
pub fn restore_agent_backup(agent_id: &str) -> UrResult<PathBuf> {
    let home_dir = dirs::home_dir()
        .ok_or_else(|| UrError::config("unable to determine user home directory"))?;
    restore_agent_backup_in_home(agent_id, &home_dir)
}

/// Restore an agent's configuration from its `.ur.bak` backup inside an explicit `home_dir`.
pub fn restore_agent_backup_in_home(agent_id: &str, home_dir: &Path) -> UrResult<PathBuf> {
    let spec = find_agent(agent_id)
        .ok_or_else(|| UrError::validation(format!("unknown coding agent: '{agent_id}'")))?;
    let target_path = resolve_agent_config_path(spec, home_dir).ok_or_else(|| {
        UrError::config(format!(
            "agent '{}' has no configuration file path to restore",
            spec.id
        ))
    })?;
    let bak_path = backup_path_for(&target_path);
    if !bak_path.is_file() {
        return Err(UrError::config(format!(
            "no backup file found at '{}'",
            bak_path.display()
        )));
    }
    let backup_content = fs::read_to_string(&bak_path).map_err(|e| {
        UrError::storage(format!(
            "failed to read backup '{}': {e}",
            bak_path.display()
        ))
    })?;
    atomic_write(&target_path, &backup_content)?;
    fs::remove_file(&bak_path).map_err(|e| {
        UrError::storage(format!(
            "restored '{}' but failed to remove backup '{}': {e}",
            target_path.display(),
            bak_path.display()
        ))
    })?;
    tracing::info!(
        agent = spec.id,
        path = %target_path.display(),
        "restored coding agent configuration from backup"
    );
    Ok(target_path)
}

/// Compute the `.ur.bak` backup path adjacent to `target_path` (e.g. `settings.json.ur.bak`).
pub fn backup_path_for(target_path: &Path) -> PathBuf {
    let mut os = target_path.as_os_str().to_os_string();
    os.push(".ur.bak");
    PathBuf::from(os)
}

fn format_shell_exports(env_vars: &BTreeMap<String, String>) -> String {
    env_vars
        .iter()
        .map(|(k, v)| format!("export {k}={}", shell_quote(v)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn render_manual_guide_preview(
    spec: &AgentSpec,
    endpoints: &NormalizedEndpoints,
    effective_model: &str,
    shell_exports: &str,
) -> String {
    let endpoint = match spec.preferred_wire_format {
        ur_core::WireFormat::AnthropicMessages => &endpoints.anthropic,
        ur_core::WireFormat::Gemini
        | ur_core::WireFormat::GeminiCli
        | ur_core::WireFormat::Antigravity => &endpoints.gemini,
        _ => &endpoints.openai,
    };

    let mut lines = vec![
        format!("# {} — Ultimate Router Setup", spec.name),
        format!("# Wire Format : {}", spec.preferred_wire_format),
        format!("# Base URL    : {endpoint}"),
        format!("# API Key     : {}", endpoints.api_key),
        format!("# Model       : {effective_model}"),
    ];
    if !shell_exports.is_empty() {
        lines.push(String::new());
        lines.push(shell_exports.to_string());
    }
    if let Some(cmd) = spec.launch_command {
        lines.push(String::new());
        lines.push(format!("# Launch: {cmd}"));
    }
    lines.join("\n")
}

fn render_patched_config(
    spec: &AgentSpec,
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    explicit_model: Option<&str>,
    effective_model: &str,
) -> UrResult<(ConfigFormat, String)> {
    match spec.id {
        "claude-code" => Ok((
            ConfigFormat::Json,
            patch_claude_code_json(existing, endpoints, explicit_model)?,
        )),
        "codex" => Ok((
            ConfigFormat::Toml,
            patch_codex_toml(existing, endpoints, effective_model),
        )),
        "opencode" => Ok((
            ConfigFormat::Json,
            patch_opencode_json(existing, endpoints, effective_model)?,
        )),
        "gemini-cli" => Ok((
            ConfigFormat::Json,
            patch_gemini_cli_json(existing, endpoints, effective_model)?,
        )),
        "aider" => Ok((
            ConfigFormat::Yaml,
            patch_aider_yaml(existing, endpoints, effective_model),
        )),
        "continue" => Ok((
            ConfigFormat::Json,
            patch_continue_json(existing, endpoints, effective_model)?,
        )),
        "goose" => Ok((
            ConfigFormat::Yaml,
            patch_goose_yaml(existing, endpoints, effective_model),
        )),
        "factory-droid" => Ok((
            ConfigFormat::Json,
            patch_factory_droid_json(existing, endpoints, effective_model)?,
        )),
        "qwen-code" => Ok((
            ConfigFormat::Json,
            patch_qwen_code_json(existing, endpoints, effective_model)?,
        )),
        "mistral-vibe" => Ok((
            ConfigFormat::Toml,
            patch_mistral_vibe_toml(existing, endpoints, effective_model),
        )),
        "hermes" => Ok((
            ConfigFormat::Yaml,
            patch_hermes_yaml(existing, endpoints, effective_model),
        )),
        "openclaw" => Ok((
            ConfigFormat::Json,
            patch_openclaw_json(existing, endpoints, effective_model)?,
        )),
        "zed" => Ok((
            ConfigFormat::Json,
            patch_zed_json(existing, endpoints, effective_model)?,
        )),
        "cline" => Ok((
            ConfigFormat::Json,
            patch_cline_json(existing, endpoints, effective_model)?,
        )),
        "kilo-code" => Ok((
            ConfigFormat::Json,
            patch_kilo_code_json(existing, endpoints, effective_model)?,
        )),
        "github-copilot" => Ok((
            ConfigFormat::Json,
            patch_github_copilot_json(existing, endpoints, effective_model)?,
        )),
        "cowork" => Ok((
            ConfigFormat::Json,
            patch_cowork_json(existing, endpoints, effective_model)?,
        )),
        "grok-build" => Ok((
            ConfigFormat::Toml,
            patch_grok_build_toml(existing, endpoints, effective_model),
        )),
        "deepseek-tui" => Ok((
            ConfigFormat::Toml,
            patch_deepseek_tui_toml(existing, endpoints, effective_model),
        )),
        "codewhale" | "forge" => Ok((
            ConfigFormat::Toml,
            patch_openai_section_toml(existing, endpoints, effective_model),
        )),
        "jcode" => Ok((
            ConfigFormat::Toml,
            patch_jcode_toml(existing, endpoints, effective_model),
        )),
        "pi" => Ok((
            ConfigFormat::Json,
            patch_pi_json(existing, endpoints, effective_model)?,
        )),
        "omp" => Ok((
            ConfigFormat::Yaml,
            patch_omp_yaml(existing, endpoints, effective_model),
        )),
        "crush" => Ok((
            ConfigFormat::Json,
            patch_crush_json(existing, endpoints, effective_model)?,
        )),
        "smelt" => Ok((
            ConfigFormat::Json,
            patch_smelt_json(existing, endpoints, effective_model)?,
        )),
        "qoder" => Ok((
            ConfigFormat::Json,
            patch_qoder_json(existing, endpoints, effective_model)?,
        )),
        "codebuddy" => Ok((
            ConfigFormat::Json,
            patch_codebuddy_json(existing, endpoints, effective_model)?,
        )),
        "auggie" => Ok((
            ConfigFormat::Json,
            patch_auggie_json(existing, endpoints, effective_model)?,
        )),
        other => Err(UrError::config(format!(
            "no auto-patcher implemented for agent '{other}'"
        ))),
    }
}

// ── JSON Patchers ──────────────────────────────────────────────────────────────

fn parse_json_object(existing: Option<&str>, label: &str) -> UrResult<Map<String, Value>> {
    let Some(raw) = existing else {
        return Ok(Map::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_str(trimmed)
        .map_err(|e| UrError::config(format!("existing {label} is not valid JSON: {e}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(UrError::config(format!(
            "existing {label} root must be a JSON object"
        ))),
    }
}

fn ensure_object_field<'a>(
    map: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    let needs_init = !matches!(map.get(key), Some(Value::Object(_)));
    if needs_init {
        map.insert(key.to_string(), Value::Object(Map::new()));
    }
    match map.get_mut(key) {
        Some(Value::Object(obj)) => obj,
        _ => unreachable!("inserted object directly above"),
    }
}

fn format_json_pretty(map: Map<String, Value>) -> UrResult<String> {
    let mut s = serde_json::to_string_pretty(&Value::Object(map))
        .map_err(|e| UrError::config(format!("failed to serialize patched JSON: {e}")))?;
    s.push('\n');
    Ok(s)
}

fn patch_claude_code_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    explicit_model: Option<&str>,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.claude/settings.json")?;
    let env = ensure_object_field(&mut root, "env");
    env.insert(
        "ANTHROPIC_BASE_URL".into(),
        Value::String(endpoints.anthropic.clone()),
    );
    env.insert(
        "ANTHROPIC_API_KEY".into(),
        Value::String(endpoints.api_key.clone()),
    );
    // Avoid Claude Code duplicate-auth warning when both API key & auth token exist
    env.remove("ANTHROPIC_AUTH_TOKEN");
    env.insert("API_TIMEOUT_MS".into(), Value::String("600000".into()));
    env.insert(
        "NO_PROXY".into(),
        Value::String("127.0.0.1,localhost".into()),
    );
    if let Some(model) = explicit_model {
        env.insert("ANTHROPIC_MODEL".into(), Value::String(model.to_string()));
    }
    format_json_pretty(root)
}

fn patch_opencode_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let doc = CstRootNode::parse(existing.unwrap_or("{\n}\n"), &ParseOptions::default()).map_err(
        |err| UrError::config(format!("OpenCode config is not valid JSON/JSONC: {err}")),
    )?;
    let root = doc
        .object_value_or_create()
        .ok_or_else(|| UrError::config("OpenCode config must contain a JSON object"))?;

    // OpenCode 2 can read legacy provider entries. Keep that format for a new file
    // and add a native entry when the user's file already uses the V2 provider map.
    let v2 = root.get("providers").is_some();
    if root.get("$schema").is_none() {
        set_opencode_string(&root, "$schema", "https://opencode.ai/config.json");
    }
    let providers = root.object_value_or_set(if v2 { "providers" } else { "provider" });
    let router = providers.object_value_or_set("ultimate-router");
    set_opencode_string(&router, "name", "Ultimate Router");
    if v2 {
        set_opencode_string(
            &router,
            "package",
            "@opencode/ai/providers/openai-compatible",
        );
    } else {
        set_opencode_string(&router, "npm", "@ai-sdk/openai-compatible");
    }
    let settings = router.object_value_or_set(if v2 { "settings" } else { "options" });
    set_opencode_string(&settings, "baseURL", &endpoints.openai);
    set_opencode_string(&settings, "apiKey", &endpoints.api_key);
    let entry = router
        .object_value_or_set("models")
        .object_value_or_set(model);
    if entry.get("name").is_none() {
        set_opencode_string(&entry, "name", model);
    }
    set_opencode_string(&root, "model", &format!("ultimate-router/{model}"));
    Ok(doc.to_string())
}

fn set_opencode_string(object: &CstObject, key: &str, value: &str) {
    let value = CstInputValue::String(value.to_string());
    if let Some(prop) = object.get(key) {
        prop.set_value(value);
    } else {
        object.append(key, value);
    }
}

fn patch_gemini_cli_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.gemini/settings.json")?;
    let security = ensure_object_field(&mut root, "security");
    let auth = ensure_object_field(security, "auth");
    auth.insert(
        "selectedType".into(),
        Value::String("gemini-api-key".into()),
    );

    let model_obj = ensure_object_field(&mut root, "model");
    model_obj.insert("name".into(), Value::String(model.to_string()));

    let env = ensure_object_field(&mut root, "env");
    env.insert(
        "GEMINI_API_BASE_URL".into(),
        Value::String(endpoints.gemini.clone()),
    );
    env.insert(
        "GOOGLE_GEMINI_BASE_URL".into(),
        Value::String(endpoints.gemini.clone()),
    );
    env.insert(
        "GEMINI_API_KEY".into(),
        Value::String(endpoints.api_key.clone()),
    );
    format_json_pretty(root)
}

fn patch_continue_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.continue/config.json")?;
    let entry = json!({
        "title": format!("Ultimate Router ({model})"),
        "provider": "openai",
        "model": model,
        "apiBase": endpoints.openai,
        "apiKey": endpoints.api_key,
    });

    let models = match root.get_mut("models") {
        Some(Value::Array(arr)) => arr,
        _ => {
            root.insert("models".into(), Value::Array(Vec::new()));
            match root.get_mut("models") {
                Some(Value::Array(arr)) => arr,
                _ => unreachable!(),
            }
        }
    };

    models.retain(|item| {
        item["model"] != model
            || !item
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("Ultimate Router"))
    });
    models.push(entry);
    format_json_pretty(root)
}

fn patch_factory_droid_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.factory/settings.json")?;
    let entry = json!({
        "model_display_name": format!("Ultimate Router ({model})"),
        "model": model,
        "base_url": endpoints.openai,
        "api_key": endpoints.api_key,
        "provider": "generic-chat-completion-api",
    });

    let custom_models = match root.get_mut("custom_models") {
        Some(Value::Array(arr)) => arr,
        _ => {
            root.insert("custom_models".into(), Value::Array(Vec::new()));
            match root.get_mut("custom_models") {
                Some(Value::Array(arr)) => arr,
                _ => unreachable!(),
            }
        }
    };

    custom_models.retain(|item| {
        item["model"] != model
            || !item
                .get("model_display_name")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with("Ultimate Router"))
    });
    custom_models.push(entry);
    root.insert("model".into(), Value::String(model.to_string()));
    format_json_pretty(root)
}

fn patch_qwen_code_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.qwen/settings.json")?;
    let security = ensure_object_field(&mut root, "security");
    let auth = ensure_object_field(security, "auth");
    auth.insert("selectedType".into(), Value::String("openai".into()));
    auth.insert("apiKey".into(), Value::String(endpoints.api_key.clone()));
    auth.insert("baseUrl".into(), Value::String(endpoints.openai.clone()));

    let model_obj = ensure_object_field(&mut root, "model");
    model_obj.insert("name".into(), Value::String(model.to_string()));
    format_json_pretty(root)
}

// Keep the most recently saved model first for detection. Replace only
// matching IDs (including Pi's effort alias), retaining other providers.
fn merge_router_models(router: &mut Map<String, Value>, mut entries: Vec<Value>) {
    if let Some(Value::Array(previous)) = router.remove("models") {
        for item in previous {
            if item["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("ur-live-"))
                || entries.iter().any(|new| new["id"] == item["id"])
            {
                continue;
            }
            entries.push(item);
        }
    }
    router.insert("models".into(), Value::Array(entries));
}

fn patch_openclaw_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.openclaw/openclaw.json")?;
    let models = ensure_object_field(&mut root, "models");
    let providers = ensure_object_field(models, "providers");
    let router = ensure_object_field(providers, "ultimate-router");
    router.insert("baseUrl".into(), json!(endpoints.openai));
    router.insert("apiKey".into(), json!(endpoints.api_key));
    router.insert("api".into(), json!("openai-completions"));
    merge_router_models(router, vec![json!({"id":model,"name":model})]);

    let agents = ensure_object_field(&mut root, "agents");
    let defaults = ensure_object_field(agents, "defaults");
    let default_model = ensure_object_field(defaults, "model");
    default_model.insert(
        "primary".into(),
        Value::String(format!("ultimate-router/{model}")),
    );
    format_json_pretty(root)
}

fn patch_zed_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.config/zed/settings.json")?;
    let language_models = ensure_object_field(&mut root, "language_models");
    let openai = ensure_object_field(language_models, "openai");
    if !openai.is_empty()
        && openai.get("api_url").and_then(Value::as_str) != Some(endpoints.openai.as_str())
    {
        return Err(UrError::config(
            "Zed already has OpenAI settings for another endpoint. Configure a separate provider in Zed to keep those settings.",
        ));
    }
    openai.insert("api_url".into(), Value::String(endpoints.openai.clone()));
    let mut available = match openai.remove("available_models") {
        Some(Value::Array(models)) => models,
        None => Vec::new(),
        _ => return Err(UrError::config("Zed available_models must be an array")),
    };
    if available
        .iter()
        .any(|entry| entry["name"] == model && crate::model_list::owned_id("zed", entry).is_none())
    {
        return Err(UrError::config(
            "This model name is already in use by a different Zed configuration.",
        ));
    }
    available.retain(|entry| entry["name"] != model);
    available.push(json!({
        "name": model,
        "display_name": format!("Ultimate Router ({model})"),
        "max_tokens": 128000,
    }));
    openai.insert("available_models".into(), Value::Array(available));

    let agent = ensure_object_field(&mut root, "agent");
    agent.insert(
        "default_model".into(),
        json!({
            "provider": "openai",
            "model": model,
        }),
    );
    format_json_pretty(root)
}

fn patch_cline_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.cline/data/globalState.json")?;
    root.insert("actModeApiProvider".into(), Value::String("openai".into()));
    root.insert("planModeApiProvider".into(), Value::String("openai".into()));
    // Cline expects base URL without trailing /v1
    root.insert(
        "openAiBaseUrl".into(),
        Value::String(endpoints.root.clone()),
    );
    root.insert(
        "actModeOpenAiModelId".into(),
        Value::String(model.to_string()),
    );
    root.insert(
        "planModeOpenAiModelId".into(),
        Value::String(model.to_string()),
    );
    root.insert(
        "openAiApiKey".into(),
        Value::String(endpoints.api_key.clone()),
    );
    format_json_pretty(root)
}

fn patch_kilo_code_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.local/share/kilo/auth.json")?;
    let providers = ensure_object_field(&mut root, "providers");
    providers.insert(
        "ultimate-router".into(),
        json!({
            "name": "Ultimate Router",
            "baseUrl": endpoints.openai,
            "apiKey": endpoints.api_key,
            "model": model,
        }),
    );
    root.insert(
        "activeProvider".into(),
        Value::String("ultimate-router".into()),
    );
    format_json_pretty(root)
}

fn patch_github_copilot_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "VS Code chatLanguageModels.json")?;
    let entry = json!({
        "id": format!("ultimate-router/{model}"),
        "name": format!("Ultimate Router ({model})"),
        "vendor": "ultimate-router",
        "baseUrl": format!("{}/chat/completions", endpoints.openai),
        "apiKey": endpoints.api_key,
        "model": model,
    });

    let models = match root.get_mut("models") {
        Some(Value::Array(arr)) => arr,
        _ => {
            root.insert("models".into(), Value::Array(Vec::new()));
            match root.get_mut("models") {
                Some(Value::Array(arr)) => arr,
                _ => unreachable!(),
            }
        }
    };
    models.retain(|item| {
        item["model"] != model
            || item.get("vendor").and_then(Value::as_str) != Some("ultimate-router")
    });
    models.push(entry);
    format_json_pretty(root)
}

fn patch_cowork_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "Claude-3p config.json")?;
    root.insert("provider".into(), Value::String("ultimate-router".into()));
    root.insert("baseUrl".into(), Value::String(endpoints.anthropic.clone()));
    root.insert("apiKey".into(), Value::String(endpoints.api_key.clone()));
    root.insert("model".into(), Value::String(model.to_string()));
    format_json_pretty(root)
}

fn patch_pi_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.pi/agent/models.json")?;
    let providers = ensure_object_field(&mut root, "providers");
    let mut models = vec![json!({"id": model, "name": model})];
    // Pi RPC selects exact IDs. Keep the pinned launch ID and the unsuffixed
    // ID that an existing T3 session may still have selected.
    if let Some((base, suffix)) = model.strip_suffix(')').and_then(|v| v.rsplit_once('('))
        && !base.is_empty()
        && let Ok(level) = suffix.parse::<ur_core::ThinkingLevel>()
        && let Some(effort) = level.effort_str()
    {
        models.push(json!({"id":base,"name":base,"reasoning":true,
            "thinkingLevelMap":{"minimal":null,"xhigh":"xhigh","max":"max"},
            "samplingParams":{"reasoning_effort":effort}}));
    }
    let router = ensure_object_field(providers, "ultimate-router");
    router.insert("baseUrl".into(), json!(endpoints.openai));
    router.insert("apiKey".into(), json!(endpoints.api_key));
    router.insert("api".into(), json!("openai-completions"));
    merge_router_models(router, models);
    format_json_pretty(root)
}

fn patch_crush_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.config/crush/crush.json")?;
    let providers = ensure_object_field(&mut root, "providers");
    let router = ensure_object_field(providers, "ultimate-router");
    router.insert("base_url".into(), json!(endpoints.openai));
    router.insert("api_key".into(), json!(endpoints.api_key));
    router.insert("type".into(), json!("openai-compat"));
    router.insert("name".into(), json!("Ultimate Router"));
    merge_router_models(router, vec![json!({"id":model,"name":model})]);
    format_json_pretty(root)
}

fn patch_smelt_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.smelt/config.json")?;
    root.insert("baseUrl".into(), Value::String(endpoints.openai.clone()));
    root.insert("apiKey".into(), Value::String(endpoints.api_key.clone()));
    root.insert("model".into(), Value::String(model.to_string()));
    root.insert("_managedBy".into(), Value::String("ultimate-router".into()));
    format_json_pretty(root)
}

fn patch_qoder_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.qoder/config.json")?;
    root.insert("provider".into(), Value::String("openai-compatible".into()));
    root.insert("baseUrl".into(), Value::String(endpoints.openai.clone()));
    root.insert("apiKey".into(), Value::String(endpoints.api_key.clone()));
    root.insert("model".into(), Value::String(model.to_string()));
    root.insert("_managedBy".into(), Value::String("ultimate-router".into()));
    format_json_pretty(root)
}

fn patch_codebuddy_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.codebuddy/config.json")?;
    let providers = ensure_object_field(&mut root, "providers");
    providers.insert(
        "ultimate-router".into(),
        json!({
            "baseUrl": endpoints.openai,
            "apiKey": endpoints.api_key,
            "model": model,
        }),
    );
    root.insert(
        "activeProvider".into(),
        Value::String("ultimate-router".into()),
    );
    format_json_pretty(root)
}

fn patch_auggie_json(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> UrResult<String> {
    let mut root = parse_json_object(existing, "~/.augment/settings.json")?;
    root.insert("apiBaseUrl".into(), Value::String(endpoints.openai.clone()));
    root.insert("apiKey".into(), Value::String(endpoints.api_key.clone()));
    root.insert("model".into(), Value::String(model.to_string()));
    root.insert("_managedBy".into(), Value::String("ultimate-router".into()));
    format_json_pretty(root)
}

// ── Comment-Preserving TOML Patchers ───────────────────────────────────────────

fn patch_codex_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    let s1 = upsert_toml_top_level_key(base, "model", &toml_quote(model));
    let s2 = upsert_toml_top_level_key(&s1, "model_provider", &toml_quote("ultimate_router"));
    let auth_header = format!(
        "{{ Authorization = {} }}",
        toml_quote(&format!("Bearer {}", endpoints.api_key))
    );
    upsert_toml_section(
        &s2,
        "model_providers.ultimate_router",
        &[
            ("name", toml_quote("Ultimate Router")),
            ("base_url", toml_quote(&endpoints.openai)),
            ("wire_api", toml_quote("responses")),
            ("http_headers", auth_header),
        ],
    )
}

fn patch_mistral_vibe_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    let s1 = upsert_toml_top_level_key(base, "active_model", &toml_quote(model));
    upsert_toml_section(
        &s1,
        "providers.ultimate_router",
        &[
            ("name", toml_quote("Ultimate Router")),
            ("api_base", toml_quote(&endpoints.openai)),
            ("api_key", toml_quote(&endpoints.api_key)),
            ("api_style", toml_quote("openai")),
        ],
    )
}

fn patch_grok_build_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    let s1 = upsert_toml_section(
        base,
        "model.ultimate_router",
        &[
            ("name", toml_quote("Ultimate Router")),
            ("model", toml_quote(model)),
            ("base_url", toml_quote(&endpoints.openai)),
            ("api_backend", toml_quote("chat_completions")),
            ("api_key", toml_quote(&endpoints.api_key)),
        ],
    );
    upsert_toml_section(&s1, "models", &[("default", toml_quote("ultimate_router"))])
}

fn patch_deepseek_tui_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    let s1 = upsert_toml_top_level_key(base, "provider", &toml_quote("openai"));
    patch_openai_section_toml(Some(&s1), endpoints, model)
}

fn patch_openai_section_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    upsert_toml_section(
        base,
        "openai",
        &[
            ("base_url", toml_quote(&endpoints.openai)),
            ("api_key", toml_quote(&endpoints.api_key)),
            ("model", toml_quote(model)),
        ],
    )
}

fn patch_jcode_toml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    upsert_toml_section(
        base,
        "providers.ultimate_router",
        &[
            ("api", toml_quote("openai")),
            ("base_url", toml_quote(&endpoints.openai)),
            ("api_key", toml_quote(&endpoints.api_key)),
            ("model", toml_quote(model)),
        ],
    )
}

fn toml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn is_toml_section_header(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('[') && trimmed.ends_with(']')
}

fn upsert_toml_top_level_key(content: &str, key: &str, raw_value: &str) -> String {
    let new_line = format!("{key} = {raw_value}");
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    let first_section = lines
        .iter()
        .position(|l| is_toml_section_header(l))
        .unwrap_or(lines.len());

    for line in &mut lines[..first_section] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((lhs, _)) = trimmed.split_once('=')
            && lhs.trim() == key
        {
            *line = new_line;
            return finish_lines(lines);
        }
    }

    // Insert before the first section (before trailing blank lines preceding the section)
    let mut insert_idx = first_section;
    while insert_idx > 0 && lines[insert_idx - 1].trim().is_empty() {
        insert_idx -= 1;
    }
    lines.insert(insert_idx, new_line);
    if insert_idx + 1 < lines.len() && is_toml_section_header(&lines[insert_idx + 1]) {
        lines.insert(insert_idx + 1, String::new());
    }
    finish_lines(lines)
}

fn upsert_toml_section(content: &str, section_name: &str, entries: &[(&str, String)]) -> String {
    let target_header = format!("[{section_name}]");
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    let mut section_block = Vec::with_capacity(entries.len() + 1);
    section_block.push(target_header.clone());
    for (k, v) in entries {
        section_block.push(format!("{k} = {v}"));
    }

    if let Some(start_idx) = lines.iter().position(|l| l.trim() == target_header) {
        let mut end_idx = start_idx + 1;
        while end_idx < lines.len() && !is_toml_section_header(&lines[end_idx]) {
            end_idx += 1;
        }
        // Preserve a single blank separator before the following section if one follows
        let has_next_section = end_idx < lines.len();
        if has_next_section {
            section_block.push(String::new());
        }
        lines.splice(start_idx..end_idx, section_block);
    } else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(section_block);
    }

    finish_lines(lines)
}

// ── Comment-Preserving YAML Patchers ───────────────────────────────────────────

fn patch_aider_yaml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    upsert_yaml_flat_keys(
        base,
        &[
            ("openai-api-base", toml_quote(&endpoints.openai)),
            ("openai-api-key", toml_quote(&endpoints.api_key)),
            ("model", toml_quote(&format!("openai/{model}"))),
        ],
    )
}

fn patch_goose_yaml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    upsert_yaml_flat_keys(
        base,
        &[
            ("GOOSE_PROVIDER", "openai".to_string()),
            ("GOOSE_MODEL", toml_quote(model)),
            ("OPENAI_HOST", toml_quote(&endpoints.root)),
            ("OPENAI_BASE_PATH", "v1/chat/completions".to_string()),
            ("OPENAI_API_KEY", toml_quote(&endpoints.api_key)),
        ],
    )
}

fn patch_hermes_yaml(
    existing: Option<&str>,
    endpoints: &NormalizedEndpoints,
    model: &str,
) -> String {
    let base = existing.unwrap_or("");
    let body = format!(
        "model:\n  default: {}\n  provider: custom\n  base_url: {}\n  api_key: {}",
        toml_quote(model),
        toml_quote(&endpoints.openai),
        toml_quote(&endpoints.api_key),
    );
    upsert_yaml_managed_block(base, "hermes", &body)
}

fn patch_omp_yaml(existing: Option<&str>, endpoints: &NormalizedEndpoints, model: &str) -> String {
    let base = existing.unwrap_or("");
    let body = format!(
        "providers:\n  ultimate-router:\n    baseUrl: {}\n    apiKey: {}\n    model: {}",
        toml_quote(&endpoints.openai),
        toml_quote(&endpoints.api_key),
        toml_quote(model),
    );
    upsert_yaml_managed_block(base, "omp", &body)
}

fn upsert_yaml_flat_keys(content: &str, entries: &[(&str, String)]) -> String {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();

    for (key, value) in entries {
        let replacement = format!("{key}: {value}");
        let mut replaced = false;
        for line in &mut lines {
            // Only replace top-level (non-indented) scalar keys
            if line.starts_with(' ') || line.starts_with('\t') || line.trim_start().starts_with('#')
            {
                continue;
            }
            if let Some((lhs, _)) = line.split_once(':')
                && lhs.trim() == *key
            {
                *line = replacement.clone();
                replaced = true;
                break;
            }
        }
        if !replaced {
            lines.push(replacement);
        }
    }

    finish_lines(lines)
}

fn upsert_yaml_managed_block(content: &str, marker_id: &str, body: &str) -> String {
    let start_marker = format!("# >>> ultimate-router:{marker_id}");
    let end_marker = format!("# <<< ultimate-router:{marker_id}");
    let mut block = vec![start_marker.clone()];
    block.extend(body.lines().map(str::to_string));
    block.push(end_marker.clone());

    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    if let Some(start_idx) = lines.iter().position(|l| l.trim() == start_marker) {
        let end_idx = lines[start_idx + 1..]
            .iter()
            .position(|l| l.trim() == end_marker)
            .map(|offset| start_idx + 1 + offset + 1)
            .unwrap_or(lines.len());
        lines.splice(start_idx..end_idx, block);
    } else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(block);
    }

    finish_lines(lines)
}

fn finish_lines(mut lines: Vec<String>) -> String {
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}

// ── Atomic File Persistence ────────────────────────────────────────────────────

fn atomic_write(path: &Path, content: &str) -> UrResult<()> {
    let parent = path.parent().ok_or_else(|| {
        UrError::storage(format!(
            "cannot determine parent directory for '{}'",
            path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        UrError::storage(format!(
            "failed to create directory '{}': {e}",
            parent.display()
        ))
    })?;

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp_path = parent.join(format!(".{file_name}.ur.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(UrError::storage(format!(
            "failed writing temp file '{}': {err}",
            tmp_path.display()
        )));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UrError::storage(format!(
            "failed atomically replacing '{}': {err}",
            path.display()
        )));
    }

    Ok(())
}
