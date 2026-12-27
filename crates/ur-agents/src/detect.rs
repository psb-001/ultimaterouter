//! Local installation & configuration detector for all 42 supported coding agents & CLI tools.
//!
//! Checks:
//! 1. Executable binaries via `which::which` plus common user-local bin locations.
//! 2. Desktop app executables and known editor extension manifests.
//! 3. Agent configuration directories & config files (e.g. `~/.claude`, `~/.codex`, `~/.config/opencode`).
//! 4. Whether existing configuration files are already routed through Ultimate Router.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ur_core::{DEFAULT_HOST, DEFAULT_PORT};

use crate::catalog::{AgentCategory, AgentSpec, all_agents, find_agent};

/// Maximum config file size inspected during router-detection scanning (2 MiB).
const MAX_INSPECT_BYTES: u64 = 2 * 1024 * 1024;

/// Installation and routing status for a single coding agent or CLI tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedAgent {
    pub id: String,
    pub name: String,
    pub category: AgentCategory,
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub config_exists: bool,
    pub app_path: Option<PathBuf>,
    pub pointed_at_router: bool,
    pub detected_base_url: Option<String>,
    pub supports_auto_patch: bool,
    pub supports_acp: bool,
}

/// Default local gateway base URL (`http://127.0.0.1:3456`).
pub fn default_gateway_base_url() -> String {
    format!("http://{DEFAULT_HOST}:{DEFAULT_PORT}")
}

/// Detect all 42 coding agents and CLI tools on the current machine against the default gateway URL.
pub fn detect_installed_agents() -> Vec<DetectedAgent> {
    detect_installed_agents_for_gateway(&default_gateway_base_url())
}

/// Detect all 42 coding agents and CLI tools against a specific Ultimate Router gateway URL.
pub fn detect_installed_agents_for_gateway(gateway_base_url: &str) -> Vec<DetectedAgent> {
    let home_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    all_agents()
        .iter()
        .map(|spec| detect_agent_in_home(spec, &home_dir, gateway_base_url, true))
        .collect()
}

/// Detect a single agent by canonical ID or alias.
pub fn detect_agent(agent_id: &str, gateway_base_url: Option<&str>) -> Option<DetectedAgent> {
    let spec = find_agent(agent_id)?;
    let home_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let url = gateway_base_url
        .map(str::to_owned)
        .unwrap_or_else(default_gateway_base_url);
    Some(detect_agent_in_home(spec, &home_dir, &url, true))
}

/// Deterministic single-agent detection scoped to an explicit `home_dir`.
///
/// When `check_system_paths` is `false`, system `PATH` and `/Applications` are skipped so tests
/// can verify detection in an isolated temporary home directory.
pub fn detect_agent_in_home(
    spec: &AgentSpec,
    home_dir: &Path,
    gateway_base_url: &str,
    check_system_paths: bool,
) -> DetectedAgent {
    let binary_path = detect_binary(spec, home_dir, check_system_paths);
    let app_path = detect_desktop_app(spec, home_dir, check_system_paths)
        .or_else(|| detect_editor_extension(spec.id, home_dir));
    let config_path = resolve_agent_config_path(spec, home_dir);
    let config_exists = config_path.as_ref().is_some_and(|p| p.is_file());

    let (pointed_at_router, detected_base_url) = if let Some(ref cfg_path) = config_path {
        if cfg_path.is_file() {
            inspect_config_file(cfg_path, gateway_base_url)
        } else {
            (false, None)
        }
    } else {
        (false, None)
    };

    let installed = binary_path.is_some() || app_path.is_some();

    DetectedAgent {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        category: spec.category,
        installed,
        binary_path,
        config_path,
        config_exists,
        app_path,
        pointed_at_router,
        detected_base_url,
        supports_auto_patch: spec.supports_auto_patch,
        supports_acp: spec.supports_acp,
    }
}

/// Resolve the concrete filesystem path for an agent's primary configuration file relative to `home_dir`.
pub fn resolve_agent_config_path(spec: &AgentSpec, home_dir: &Path) -> Option<PathBuf> {
    // Platform-native overrides for VS Code Copilot & Claude Cowork (3p)
    match spec.id {
        "pi" if dirs::home_dir().as_deref() == Some(home_dir) => {
            if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
            {
                return Some(dir.join("models.json"));
            }
        }
        "opencode" => {
            let config_home = if dirs::home_dir().as_deref() == Some(home_dir) {
                std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            } else {
                None
            };
            let dir = config_home
                .unwrap_or_else(|| home_dir.join(".config"))
                .join("opencode");
            let jsonc = dir.join("opencode.jsonc");
            return Some(if jsonc.is_file() {
                jsonc
            } else {
                dir.join("opencode.json")
            });
        }
        "github-copilot" => {
            #[cfg(target_os = "macos")]
            {
                return Some(
                    home_dir
                        .join("Library")
                        .join("Application Support")
                        .join("Code")
                        .join("User")
                        .join("chatLanguageModels.json"),
                );
            }
            #[cfg(target_os = "windows")]
            {
                if let Ok(appdata) = std::env::var("APPDATA") {
                    if !appdata.trim().is_empty() {
                        return Some(
                            PathBuf::from(appdata)
                                .join("Code")
                                .join("User")
                                .join("chatLanguageModels.json"),
                        );
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                return Some(
                    home_dir
                        .join(".config")
                        .join("Code")
                        .join("User")
                        .join("chatLanguageModels.json"),
                );
            }
        }
        "cowork" => {
            #[cfg(target_os = "macos")]
            {
                return Some(
                    home_dir
                        .join("Library")
                        .join("Application Support")
                        .join("Claude-3p")
                        .join("config.json"),
                );
            }
            #[cfg(target_os = "windows")]
            {
                if let Ok(appdata) = std::env::var("APPDATA") {
                    if !appdata.trim().is_empty() {
                        return Some(PathBuf::from(appdata).join("Claude-3p").join("config.json"));
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                return Some(
                    home_dir
                        .join(".config")
                        .join("Claude-3p")
                        .join("config.json"),
                );
            }
        }
        _ => {}
    }

    let template = spec.config_path_template?;
    Some(expand_tilde_path(template, home_dir))
}

/// Expand a `~/...` template path using an explicit `home_dir`.
pub fn expand_tilde_path(template: &str, home_dir: &Path) -> PathBuf {
    if let Some(stripped) = template.strip_prefix("~/") {
        let mut out = home_dir.to_path_buf();
        for component in stripped.split('/') {
            if !component.is_empty() {
                out.push(component);
            }
        }
        out
    } else if template == "~" {
        home_dir.to_path_buf()
    } else {
        PathBuf::from(template)
    }
}

fn detect_binary(spec: &AgentSpec, home_dir: &Path, check_system_paths: bool) -> Option<PathBuf> {
    // 1. Check standard PATH using `which`
    if check_system_paths {
        for bin in &spec.binary_names {
            if let Ok(found) = which::which(bin) {
                return Some(found);
            }
        }
    }

    // 2. Check common user-local executable directories
    let mut local_bin_dirs = vec![
        home_dir.join(".local").join("bin"),
        home_dir.join(".cargo").join("bin"),
        home_dir.join(".grok").join("bin"),
        home_dir.join(".devin").join("bin"),
        home_dir
            .join(".local")
            .join("share")
            .join("devin")
            .join("bin"),
        home_dir.join("bin"),
    ];
    #[cfg(unix)]
    if check_system_paths {
        local_bin_dirs
            .extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    }
    #[cfg(not(unix))]
    let _ = &mut local_bin_dirs;

    for bin in &spec.binary_names {
        for dir in &local_bin_dirs {
            let candidate = dir.join(bin);
            if is_executable(&candidate) {
                return Some(candidate);
            }
            #[cfg(target_os = "windows")]
            {
                let exe = dir.join(format!("{bin}.exe"));
                if is_executable(&exe) {
                    return Some(exe);
                }
            }
        }
    }

    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["exe", "com", "bat", "cmd"]
                    .iter()
                    .any(|suffix| ext.eq_ignore_ascii_case(suffix))
            })
}

fn has_app_executable(bundle: &Path) -> bool {
    fs::read_dir(bundle.join("Contents/MacOS"))
        .is_ok_and(|files| files.flatten().any(|entry| is_executable(&entry.path())))
}

fn detect_desktop_app(
    spec: &AgentSpec,
    home_dir: &Path,
    check_system_paths: bool,
) -> Option<PathBuf> {
    let app_names: &[&str] = match spec.id {
        "cursor" => &["Cursor.app"],
        "windsurf" => &["Windsurf.app"],
        "zed" => &["Zed.app"],
        "cowork" => &["Claude.app"],
        "antigravity-ide" => &["Antigravity.app"],
        "kiro-ide" => &["Kiro.app"],
        "trae-ide" => &["Trae.app"],
        "qoder" => &["Qoder.app"],
        "amazon-q" => &["Amazon Q.app"],
        "opencode" => &["OpenCode.app"],
        "codex" => &["Codex.app"],
        _ => &[],
    };

    if app_names.is_empty() {
        return None;
    }

    // Check ~/Applications/<App>.app first (works across platforms & in temp-home tests)
    for app in app_names {
        let user_app = home_dir.join("Applications").join(app);
        if has_app_executable(&user_app) {
            return Some(user_app);
        }
    }

    if !check_system_paths {
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        for app in app_names {
            let sys_app = PathBuf::from("/Applications").join(app);
            if has_app_executable(&sys_app) {
                return Some(sys_app);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let slug = spec.id.trim_end_matches("-ide");
        let linux_candidates = [
            PathBuf::from(format!("/usr/share/applications/{slug}.desktop")),
            home_dir
                .join(".local")
                .join("share")
                .join("applications")
                .join(format!("{slug}.desktop")),
            PathBuf::from(format!("/opt/{slug}/{slug}")),
        ];
        for candidate in linux_candidates {
            let valid = if candidate.extension().is_some_and(|ext| ext == "desktop") {
                fs::read_to_string(&candidate).ok().is_some_and(|data| {
                    data.lines()
                        .find_map(|line| line.strip_prefix("Exec="))
                        .and_then(|command| {
                            let command = command.trim_start();
                            if let Some(quoted) = command.strip_prefix('"') {
                                quoted.split_once('"').map(|(path, _)| path)
                            } else {
                                command.split_whitespace().next()
                            }
                        })
                        .is_some_and(|exe| {
                            let path = Path::new(exe);
                            if path.is_absolute() {
                                is_executable(path)
                            } else {
                                which::which(exe).is_ok()
                            }
                        })
                })
            } else {
                is_executable(&candidate)
            };
            if valid {
                return Some(candidate);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            for app in app_names {
                let stem = app.trim_end_matches(".app");
                let candidate = PathBuf::from(&local_app_data).join("Programs").join(stem);
                if fs::read_dir(&candidate).is_ok_and(|entries| {
                    entries.flatten().any(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&format!("{stem}.exe"))
                            && is_executable(&entry.path())
                    })
                }) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

fn detect_editor_extension(id: &str, home_dir: &Path) -> Option<PathBuf> {
    let ids: &[&str] = match id {
        "github-copilot" => &["github.copilot", "github.copilot-chat"],
        "cline" => &["saoudrizwan.claude-dev"],
        "continue" => &["continue.continue"],
        "kilo-code" => &["kilocode.kilo-code"],
        "roo-code" => &["rooveterinaryinc.roo-cline"],
        "amazon-q" => &["amazonwebservices.amazon-q-vscode"],
        _ => return None,
    };
    for editor in [".vscode", ".vscode-insiders", ".cursor", ".windsurf"] {
        let Ok(entries) = fs::read_dir(home_dir.join(editor).join("extensions")) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if ids.iter().any(|id| {
                name == *id
                    || name
                        .strip_prefix(id)
                        .is_some_and(|suffix| suffix.starts_with('-'))
            }) && entry.path().join("package.json").is_file()
            {
                return Some(entry.path());
            }
        }
    }
    None
}

/// Read the first (most recently saved) Pi router model without reading or returning credentials.
pub fn detect_pi_router_model(path: &Path, gateway_base_url: &str) -> Option<String> {
    if fs::metadata(path).ok()?.len() > MAX_INSPECT_BYTES {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let provider = value.pointer("/providers/ultimate-router")?;
    if !url_matches_gateway(
        provider["baseUrl"].as_str()?,
        &gateway_match_variants(gateway_base_url),
    ) {
        return None;
    }
    let models = provider["models"].as_array()?;
    let selected = models.first()?["id"].as_str()?;
    Some(selected.to_owned())
}

fn inspect_config_file(path: &Path, gateway_base_url: &str) -> (bool, Option<String>) {
    let Ok(meta) = fs::metadata(path) else {
        return (false, None);
    };
    if meta.len() > MAX_INSPECT_BYTES {
        tracing::debug!(
            path = %path.display(),
            bytes = meta.len(),
            "skipping oversized agent config during router inspection"
        );
        return (false, None);
    }
    let Ok(content) = fs::read_to_string(path) else {
        return (false, None);
    };
    inspect_config_for_router(&content, gateway_base_url)
}

/// Inspect a config file's text contents (JSON, TOML, YAML, or env) to determine whether it
/// points at Ultimate Router and return the detected base URL if found.
pub fn inspect_config_for_router(content: &str, gateway_base_url: &str) -> (bool, Option<String>) {
    let target_variants = gateway_match_variants(gateway_base_url);
    let mut urls = Vec::new();

    // Try JSON first for exact structured extraction
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(content) {
        collect_json_urls(&value, &mut urls);
    }

    // Fallback/augment with line-based extraction for TOML, YAML, and env files
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(url) = extract_url_from_line(trimmed)
            && !urls.contains(&url)
        {
            urls.push(url);
        }
    }

    // Check if any extracted URL matches the target Ultimate Router gateway
    for candidate in &urls {
        if url_matches_gateway(candidate, &target_variants) {
            return (true, Some(candidate.clone()));
        }
    }

    // Also recognize explicit Ultimate Router provider markers even if user changed port
    let lower = content.to_ascii_lowercase();
    let has_ur_marker = lower.contains("ultimate-router")
        || lower.contains("ultimate_router")
        || lower.contains("ultimaterouter");

    if has_ur_marker {
        return (true, urls.into_iter().next());
    }

    (false, urls.into_iter().next())
}

fn collect_json_urls(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let key_lower = k.to_ascii_lowercase();
                let is_url_key = key_lower.contains("base_url")
                    || key_lower.contains("baseurl")
                    || key_lower.contains("apibase")
                    || key_lower.contains("api_base")
                    || key_lower.contains("api_url")
                    || key_lower.contains("openai_host");
                if is_url_key {
                    if let Some(s) = v.as_str() {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() && !out.iter().any(|u| u == trimmed) {
                            out.push(trimmed.to_string());
                        }
                    }
                } else {
                    collect_json_urls(v, out);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_urls(item, out);
            }
        }
        _ => {}
    }
}

fn extract_url_from_line(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let relevant_key = lower.contains("base_url")
        || lower.contains("baseurl")
        || lower.contains("api_base")
        || lower.contains("api-base")
        || lower.contains("api_url")
        || lower.contains("openai_host")
        || lower.contains("http://")
        || lower.contains("https://");
    if !relevant_key {
        return None;
    }

    let start = line.find("http://").or_else(|| line.find("https://"))?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}' | ']' | ')'))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches('/');
    if candidate.is_empty() {
        None
    } else {
        Some(candidate.to_string())
    }
}

fn gateway_match_variants(gateway_base_url: &str) -> Vec<String> {
    let normalized = gateway_base_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/v1beta")
        .trim_end_matches("/v1")
        .to_ascii_lowercase();

    let mut variants = Vec::new();
    if !normalized.is_empty() {
        variants.push(normalized.clone());
        if normalized.contains("127.0.0.1") {
            variants.push(normalized.replace("127.0.0.1", "localhost"));
            variants.push(normalized.replace("127.0.0.1", "0.0.0.0"));
        } else if normalized.contains("localhost") {
            variants.push(normalized.replace("localhost", "127.0.0.1"));
            variants.push(normalized.replace("localhost", "0.0.0.0"));
        } else if normalized.contains("0.0.0.0") {
            variants.push(normalized.replace("0.0.0.0", "127.0.0.1"));
            variants.push(normalized.replace("0.0.0.0", "localhost"));
        }
    }
    variants
}

fn url_matches_gateway(candidate: &str, target_variants: &[String]) -> bool {
    let normalized = candidate.trim().trim_end_matches('/').to_ascii_lowercase();

    target_variants.iter().any(|target| {
        normalized == *target
            || normalized
                .strip_prefix(target.as_str())
                .is_some_and(|rest| rest.starts_with('/') || rest.is_empty())
    })
}
