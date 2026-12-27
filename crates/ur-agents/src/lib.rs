//! Coding-agent & CLI tool integration ecosystem for **Ultimate Router** (`ur-agents`).
//!
//! Unifies integrations across `claude-code-router` (10 profile kinds), `9router` (25 CLI tools +
//! MITM IDEs), and `OmniRoute` (40 CLI tools + 15 ACP backends + 4 Cloud Agents):
//! - [`catalog`] — Complete catalog of 42 coding agents, IDE extensions, desktop IDEs, agent
//!   frameworks, cloud agents, and ACP backends.
//! - [`detect`] — Cross-platform binary, app bundle, config directory, and active-router detection.
//! - [`patcher`] — Safe, atomic, `.ur.bak`-preserving configuration generator, patcher, and rollback.
//! - [`presets`] — Built-in routing presets & OmniRoute's 6 Mode Packs ready to apply to
//!   [`ur_core::UltimateConfig`].
//! - [`statusline`] — `claude-code-router`-compatible ANSI / plain-text statusline renderer.

pub mod catalog;
pub mod detect;
pub mod patcher;
pub mod presets;
pub mod statusline;

// Flat convenience re-exports for downstream crates (`ur-gateway`, `ur-cli`, `ur-desktop`)
mod model_list;
pub use model_list::{ModelChanges, has_model_list, read_model_list};

pub use catalog::{
    AGENT_COUNT, AgentCategory, AgentSpec, acp_capable_agents, agent_aliases, agents_by_category,
    all_agents, auto_patchable_agents, find_agent,
};
pub use detect::{
    DetectedAgent, default_gateway_base_url, detect_agent, detect_agent_in_home,
    detect_installed_agents, detect_installed_agents_for_gateway, detect_pi_router_model,
    expand_tilde_path, inspect_config_for_router, resolve_agent_config_path,
};
pub use patcher::{
    AgentConfigSnippet, ConfigFormat, PatchResult, apply_agent_config, apply_agent_config_in_home,
    apply_model_changes, backup_path_for, build_agent_env, generate_agent_snippet,
    normalize_root_url, restore_agent_backup, restore_agent_backup_in_home,
};
pub use presets::{
    BUILTIN_PRESET_COUNT, ModePackWeights, apply_preset_to_config, builtin_presets, find_preset,
    mode_pack_weights,
};
pub use statusline::{
    ClaudeContextWindow, ClaudeCostInfo, ClaudeCurrentUsage, ClaudeModelField,
    ClaudeStatuslineInput, ClaudeWorkspaceInfo, RouterStatusSnapshot, StatuslineOptions,
    format_cost_usd, format_token_count, parse_claude_statusline_input, parse_router_status,
    render_statusline, render_statusline_from_json,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use chrono::Utc;
    use ur_core::{ComboStrategy, GatewayStatus, TokenSaverMode, UltimateConfig, WireFormat};

    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempHome {
        path: PathBuf,
    }

    impl TempHome {
        fn new(label: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ur-agents-test-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp home dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    // ── 1. Catalog Tests ───────────────────────────────────────────────────────

    #[test]
    fn catalog_registers_all_42_unique_agents() {
        let agents = all_agents();
        assert_eq!(agents.len(), AGENT_COUNT);
        assert_eq!(agents.len(), 42);

        let mut seen_ids = HashSet::new();
        for spec in agents {
            assert!(
                seen_ids.insert(spec.id),
                "duplicate agent ID in catalog: {}",
                spec.id
            );
            assert!(!spec.name.is_empty(), "empty name for {}", spec.id);
            assert!(
                !spec.description.is_empty(),
                "empty description for {}",
                spec.id
            );
            assert!(
                !spec.setup_instructions.is_empty(),
                "empty setup_instructions for {}",
                spec.id
            );
            assert!(!spec.sources.is_empty(), "empty sources for {}", spec.id);

            // Verify AgentSpec serializes cleanly to JSON
            let serialized = serde_json::to_value(spec).expect("serialize AgentSpec");
            assert_eq!(serialized["id"], spec.id);
        }

        let required_ids = [
            "claude-code",
            "codex",
            "gemini-cli",
            "opencode",
            "cline",
            "roo-code",
            "kilo-code",
            "cursor",
            "windsurf",
            "factory-droid",
            "aider",
            "continue",
            "goose",
            "amp",
            "qwen-code",
            "mistral-vibe",
            "github-copilot",
            "zed",
            "hermes",
            "openclaw",
            "cowork",
            "devin",
            "jules",
            "grok-build",
            "deepseek-tui",
            "codewhale",
            "jcode",
            "pi",
            "omp",
            "crush",
            "forge",
            "smelt",
            "opendesign",
            "antigravity-ide",
            "kiro-ide",
            "trae-ide",
            "qoder",
            "codebuddy",
            "codex-cloud",
            "cursor-cloud",
            "auggie",
            "amazon-q",
        ];
        assert_eq!(required_ids.len(), 42);
        for id in required_ids {
            assert!(
                find_agent(id).is_some(),
                "required agent '{id}' missing from catalog"
            );
        }
    }

    #[test]
    fn catalog_aliases_categories_and_acp_coverage() {
        assert_eq!(find_agent("claude").unwrap().id, "claude-code");
        assert_eq!(find_agent("CLAUDE_CODE").unwrap().id, "claude-code");
        assert_eq!(find_agent("droid").unwrap().id, "factory-droid");
        assert_eq!(find_agent("roo").unwrap().id, "roo-code");
        assert_eq!(find_agent("kilo").unwrap().id, "kilo-code");
        assert_eq!(find_agent("qwen").unwrap().id, "qwen-code");
        assert_eq!(find_agent("vibe").unwrap().id, "mistral-vibe");
        assert_eq!(find_agent("copilot").unwrap().id, "github-copilot");
        assert_eq!(find_agent("gemini").unwrap().id, "gemini-cli");
        assert_eq!(find_agent("antigravity").unwrap().id, "antigravity-ide");
        assert_eq!(find_agent("kiro").unwrap().id, "kiro-ide");
        assert_eq!(find_agent("trae").unwrap().id, "trae-ide");
        assert_eq!(find_agent("grok").unwrap().id, "grok-build");
        assert_eq!(find_agent("amazonq").unwrap().id, "amazon-q");
        assert!(find_agent("nonexistent-agent").is_none());

        for category in AgentCategory::all() {
            let group = agents_by_category(*category);
            assert!(
                !group.is_empty(),
                "category {category} must have at least one agent"
            );
            let parsed: AgentCategory = category.as_str().parse().expect("parse AgentCategory");
            assert_eq!(parsed, *category);
        }

        // At least 15 ACP backends (OmniRoute parity)
        assert!(acp_capable_agents().len() >= 15);
        assert!(auto_patchable_agents().len() >= 25);
        assert_eq!(
            find_agent("claude-code").unwrap().preferred_wire_format,
            WireFormat::AnthropicMessages
        );
        assert_eq!(
            find_agent("codex").unwrap().preferred_wire_format,
            WireFormat::OpenAiResponses
        );
        assert_eq!(
            find_agent("gemini-cli").unwrap().preferred_wire_format,
            WireFormat::Gemini
        );
    }

    // ── 2. Environment & Snippet Generation Tests ──────────────────────────────

    #[test]
    fn env_generation_for_core_agents() {
        // Claude Code (without model override -> omits ANTHROPIC_MODEL for scenario routing)
        let cc_default =
            build_agent_env("claude-code", "http://127.0.0.1:3456/v1/", "sk-ur-1", None);
        assert_eq!(
            cc_default.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456")
        );
        assert_eq!(
            cc_default.get("ANTHROPIC_API_KEY").map(String::as_str),
            Some("sk-ur-1")
        );
        assert_eq!(
            cc_default.get("API_TIMEOUT_MS").map(String::as_str),
            Some("600000")
        );
        assert!(!cc_default.contains_key("ANTHROPIC_MODEL"));

        // Claude Code with explicit model override
        let cc_model = build_agent_env(
            "claude",
            "http://127.0.0.1:3456",
            "sk-ur-1",
            Some("anthropic,claude-opus-4-6(high)"),
        );
        assert_eq!(
            cc_model.get("ANTHROPIC_MODEL").map(String::as_str),
            Some("anthropic,claude-opus-4-6(high)")
        );

        // Codex
        let codex = build_agent_env(
            "codex",
            "http://127.0.0.1:3456",
            "sk-ur-2",
            Some("gpt-5-codex"),
        );
        assert_eq!(
            codex.get("OPENAI_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456/v1")
        );
        assert_eq!(
            codex.get("OPENAI_API_KEY").map(String::as_str),
            Some("sk-ur-2")
        );
        assert_eq!(
            codex.get("CODEX_MODEL").map(String::as_str),
            Some("gpt-5-codex")
        );

        // OpenCode
        let oc = build_agent_env("opencode", "http://127.0.0.1:3456", "sk-ur-3", None);
        assert_eq!(
            oc.get("OPENAI_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456/v1")
        );
        assert_eq!(
            oc.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456")
        );
        assert_eq!(
            oc.get("OPENAI_API_KEY").map(String::as_str),
            Some("sk-ur-3")
        );

        // Gemini CLI
        let gem = build_agent_env(
            "gemini-cli",
            "http://127.0.0.1:3456/v1beta/",
            "sk-ur-4",
            Some("gemini-2.5-pro"),
        );
        assert_eq!(
            gem.get("GEMINI_API_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456/v1beta")
        );
        assert_eq!(
            gem.get("GOOGLE_GEMINI_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:3456/v1beta")
        );
        assert_eq!(
            gem.get("GEMINI_API_KEY").map(String::as_str),
            Some("sk-ur-4")
        );
        assert_eq!(
            gem.get("GEMINI_MODEL").map(String::as_str),
            Some("gemini-2.5-pro")
        );

        // Unknown agent yields empty env
        assert!(build_agent_env("unknown-xyz", "http://127.0.0.1:3456", "k", None).is_empty());
    }

    #[test]
    fn snippet_generation_and_shell_quoting() {
        let snippet = generate_agent_snippet(
            "claude-code",
            "http://127.0.0.1:3456",
            "sk-key'with$chars",
            Some("claude-sonnet-4-6"),
        )
        .expect("generate claude-code snippet");
        assert_eq!(snippet.format, ConfigFormat::Json);
        assert_eq!(
            snippet.target_path.as_deref(),
            Some("~/.claude/settings.json")
        );
        assert!(
            snippet
                .shell_exports
                .contains("export ANTHROPIC_BASE_URL='http://127.0.0.1:3456'")
        );
        assert!(snippet.shell_exports.contains("sk-key'\\''with$chars"));
        assert!(
            snippet
                .launch_command
                .as_deref()
                .unwrap()
                .ends_with(" claude")
        );
        let preview_json: serde_json::Value =
            serde_json::from_str(&snippet.config_preview).expect("valid JSON preview");
        assert_eq!(
            preview_json["env"]["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:3456"
        );

        let cursor_snippet = generate_agent_snippet(
            "cursor",
            "http://127.0.0.1:3456",
            "sk-ur-cursor",
            Some("claude-sonnet-4-6"),
        )
        .expect("generate cursor manual snippet");
        assert_eq!(cursor_snippet.format, ConfigFormat::ManualGuide);
        assert!(
            cursor_snippet
                .instructions
                .contains("http://127.0.0.1:3456/v1")
        );
        assert!(
            cursor_snippet
                .config_preview
                .contains("http://127.0.0.1:3456/v1")
        );

        assert!(generate_agent_snippet("nope", "http://127.0.0.1:3456", "k", None).is_err());
    }

    #[test]
    fn pi_keeps_plain_rpc_id_when_effort_is_pinned() {
        let home = TempHome::new("pi-effort");
        let gateway = "http://127.0.0.1:3456";
        let target = "mel/gpt-6.1-terra(xhigh)";
        let patch =
            apply_agent_config_in_home("pi", gateway, "fixture", Some(target), false, home.path())
                .unwrap();
        let root: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&patch.target_path).unwrap()).unwrap();
        let alias = &root["providers"]["ultimate-router"]["models"][1];
        assert_eq!(alias["id"], "mel/gpt-6.1-terra");
        assert_eq!(alias["samplingParams"]["reasoning_effort"], "xhigh");
        assert_eq!(
            detect_pi_router_model(&patch.target_path, gateway).as_deref(),
            Some(target)
        );
    }

    #[test]
    fn release_zed_preserves_existing_provider() {
        let home = TempHome::new("zed-conflict");
        let path = home.path().join(".config/zed/settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"{"language_models":{"openai":{"api_url":"https://example.org/v1","available_models":[{"name":"mel/auto","max_tokens":32}]}}}"#;
        std::fs::write(&path, original).unwrap();
        assert!(
            apply_agent_config_in_home(
                "zed",
                "http://localhost:3456",
                "test",
                Some("mel/auto"),
                false,
                home.path()
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn model_list_batch_updates_have_one_restorable_backup() {
        for spec in all_agents().iter().filter(|a| has_model_list(a.id)) {
            let home = TempHome::new(spec.id);
            let gateway = "http://127.0.0.1:3456";
            let original = apply_agent_config_in_home(
                spec.id,
                gateway,
                "test",
                Some("mel/old(high)"),
                false,
                home.path(),
            )
            .unwrap();
            assert_eq!(
                read_model_list(spec.id, &original.target_path),
                ["mel/old(high)"],
                "{}",
                spec.id
            );
            let changes = ModelChanges {
                added: vec!["openai/new".into(), "groq/new".into()],
                removed: vec!["mel/old(high)".into()],
            };
            let preview = crate::patcher::patch_in_home(
                spec.id,
                gateway,
                "test",
                Some("groq/new"),
                true,
                home.path(),
                &changes,
            )
            .unwrap();
            assert_eq!(
                std::fs::read_to_string(&original.target_path).unwrap(),
                original.new_content
            );
            let patch = crate::patcher::patch_in_home(
                spec.id,
                gateway,
                "test",
                Some("groq/new"),
                false,
                home.path(),
                &changes,
            )
            .unwrap();
            assert_eq!(patch.new_content, preview.new_content);
            assert_eq!(
                std::fs::read_to_string(patch.backup_path.unwrap()).unwrap(),
                original.new_content
            );
            let mut models = read_model_list(spec.id, &patch.target_path);
            models.sort();
            assert_eq!(models, ["groq/new", "openai/new"], "{}", spec.id);
            assert!(!patch.new_content.contains("mel/old"));
        }
    }

    #[test]
    fn adding_models_preserves_other_providers_without_duplicates() {
        for agent in [
            "pi",
            "opencode",
            "openclaw",
            "crush",
            "zed",
            "continue",
            "factory-droid",
            "github-copilot",
        ] {
            let home = TempHome::new(agent);
            let gateway = "http://127.0.0.1:3456";
            for model in ["mel/alpha", "openai/beta", "openai/beta"] {
                let patch = apply_agent_config_in_home(
                    agent,
                    gateway,
                    "test",
                    Some(model),
                    false,
                    home.path(),
                )
                .unwrap_or_else(|e| panic!("{agent}: {e}"));
                if model == "openai/beta" {
                    assert!(patch.new_content.contains("mel/alpha"), "{agent}");
                    assert!(patch.new_content.contains("openai/beta"), "{agent}");
                    if agent == "pi" {
                        assert_eq!(
                            detect_pi_router_model(&patch.target_path, gateway).as_deref(),
                            Some(model)
                        );
                    }
                }
            }
            let repeat = apply_agent_config_in_home(
                agent,
                gateway,
                "test",
                Some("openai/beta"),
                true,
                home.path(),
            )
            .unwrap();
            assert!(!repeat.changed, "{agent} duplicated a saved model");
        }
    }

    #[test]
    fn pi_snippet_selects_saved_model_and_detection_reads_it_from_models_json() {
        let home = TempHome::new("pi-model");
        let gateway = "http://127.0.0.1:3456";
        let target = "workbuddy/kimi-k3.2-flash";
        let patch =
            apply_agent_config_in_home("pi", gateway, "sk-ur-pi", Some(target), false, home.path())
                .expect("patch pi models.json");

        let snippet = generate_agent_snippet("pi", gateway, "sk-ur-pi", Some(target))
            .expect("generate pi snippet");
        assert_eq!(
            snippet.launch_command.as_deref(),
            Some("pi --provider ultimate-router --model 'workbuddy/kimi-k3.2-flash'")
        );
        assert!(snippet.config_preview.contains(target));

        let detected = detect_agent_in_home(find_agent("pi").unwrap(), home.path(), gateway, false);
        assert!(
            !detected.installed,
            "writing models.json must not mark Pi installed"
        );
        assert!(detected.pointed_at_router);
        assert_eq!(
            detected
                .config_path
                .as_deref()
                .and_then(|path| detect_pi_router_model(path, gateway))
                .as_deref(),
            Some(target)
        );
        assert_eq!(
            detect_pi_router_model(&patch.target_path, gateway).as_deref(),
            Some(target)
        );
    }

    // ── 3. Dry-Run, Temp-Dir Patching, Backup & Restore Tests ──────────────────

    #[test]
    fn dry_run_does_not_mutate_filesystem() {
        let home = TempHome::new("dry-run");
        let res = apply_agent_config_in_home(
            "claude-code",
            "http://127.0.0.1:3456",
            "sk-dry",
            Some("claude-opus-4-6"),
            true,
            home.path(),
        )
        .expect("dry run patch");

        assert!(res.dry_run);
        assert!(res.created_new);
        assert!(res.changed);
        assert!(res.backup_path.is_none());
        assert!(!res.target_path.exists());
        assert!(!backup_path_for(&res.target_path).exists());
        assert!(res.new_content.contains("ANTHROPIC_BASE_URL"));
        assert!(res.new_content.contains("claude-opus-4-6"));
    }

    #[test]
    fn opencode_updates_native_jsonc_without_losing_existing_models_or_comments() {
        let home = TempHome::new("opencode-jsonc");
        let path = home.path().join(".config/opencode/opencode.jsonc");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"{
  // Keep this user setting.
  "username": "developer",
  "providers": {
    "another-provider": { "models": { "coder": { "name": "Coder" } } },
  },
}
"#;
        fs::write(&path, original).unwrap();
        let apply = |model, dry_run| {
            apply_agent_config_in_home(
                "opencode",
                "http://127.0.0.1:8456",
                "local-test-key",
                Some(model),
                dry_run,
                home.path(),
            )
            .unwrap()
        };
        let first = apply("openrouter/qwen/coder", true);
        assert_eq!(first.target_path, path);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let first = apply("openrouter/qwen/coder", false);
        assert_eq!(
            fs::read_to_string(first.backup_path.unwrap()).unwrap(),
            original
        );
        let second = apply("ollama/local-coder", false);
        assert!(!path.with_extension("json").exists());
        assert!(second.new_content.contains("// Keep this user setting."));
        assert!(second.new_content.contains("another-provider"));
        assert!(second.new_content.contains("\"openrouter/qwen/coder\":"));
        assert!(
            second
                .new_content
                .contains("\"model\": \"ultimate-router/ollama/local-coder\"")
        );
        assert!(
            second
                .new_content
                .contains("@opencode/ai/providers/openai-compatible")
        );
        assert!(!apply("ollama/local-coder", false).changed);
    }

    #[test]
    fn claude_code_patch_preserves_keys_creates_backup_and_restores() {
        let home = TempHome::new("claude-backup");
        let settings_path = home.path().join(".claude").join("settings.json");
        fs::create_dir_all(settings_path.parent().unwrap()).unwrap();
        let original = r#"{
  "theme": "dark",
  "env": {
    "CUSTOM_KEEP": "yes",
    "ANTHROPIC_AUTH_TOKEN": "stale-token"
  }
}
"#;
        fs::write(&settings_path, original).unwrap();

        // Patch
        let res = apply_agent_config_in_home(
            "claude-code",
            "http://127.0.0.1:3456",
            "sk-ur-secret",
            Some("claude-sonnet-4-6"),
            false,
            home.path(),
        )
        .expect("patch claude-code");

        assert!(!res.dry_run);
        assert!(!res.created_new);
        assert!(res.changed);
        let bak_path = res.backup_path.expect("backup created");
        assert!(bak_path.ends_with("settings.json.ur.bak"));
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), original);

        let patched: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(patched["theme"], "dark");
        assert_eq!(patched["env"]["CUSTOM_KEEP"], "yes");
        assert!(patched["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
        assert_eq!(
            patched["env"]["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:3456"
        );
        assert_eq!(patched["env"]["ANTHROPIC_API_KEY"], "sk-ur-secret");
        assert_eq!(patched["env"]["ANTHROPIC_MODEL"], "claude-sonnet-4-6");

        // Second identical patch is idempotent
        let res2 = apply_agent_config_in_home(
            "claude-code",
            "http://127.0.0.1:3456",
            "sk-ur-secret",
            Some("claude-sonnet-4-6"),
            false,
            home.path(),
        )
        .expect("second patch");
        assert!(!res2.changed);

        // Restore from backup
        let restored = restore_agent_backup_in_home("claude-code", home.path()).unwrap();
        assert_eq!(restored, settings_path);
        assert_eq!(fs::read_to_string(&settings_path).unwrap(), original);
        assert!(!bak_path.exists());
    }

    #[test]
    fn codex_toml_patch_preserves_comments_and_sections_with_backup() {
        let home = TempHome::new("codex-toml");
        let cfg_path = home.path().join(".codex").join("config.toml");
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        let original = "# User Codex config\napproval_policy = \"on-request\"\nmodel = \"old-model\"\n\n[sandbox]\nmode = \"workspace-write\"\n";
        fs::write(&cfg_path, original).unwrap();

        let res = apply_agent_config_in_home(
            "codex",
            "http://127.0.0.1:3456",
            "sk-codex-key",
            Some("gpt-5-codex"),
            false,
            home.path(),
        )
        .expect("patch codex");

        assert!(res.changed);
        let bak = res.backup_path.expect("codex backup");
        assert_eq!(fs::read_to_string(&bak).unwrap(), original);

        let content = fs::read_to_string(&cfg_path).unwrap();
        assert!(content.contains("# User Codex config"));
        assert!(content.contains("approval_policy = \"on-request\""));
        assert!(content.contains("model = \"gpt-5-codex\""));
        assert!(content.contains("model_provider = \"ultimate_router\""));
        assert!(content.contains("[sandbox]\nmode = \"workspace-write\""));
        assert!(content.contains("[model_providers.ultimate_router]"));
        assert!(content.contains("base_url = \"http://127.0.0.1:3456/v1\""));
        assert!(content.contains("wire_api = \"responses\""));
        assert!(content.contains("Authorization = \"Bearer sk-codex-key\""));

        // Re-running is idempotent
        let res2 = apply_agent_config_in_home(
            "codex",
            "http://127.0.0.1:3456",
            "sk-codex-key",
            Some("gpt-5-codex"),
            false,
            home.path(),
        )
        .expect("idempotent codex patch");
        assert!(!res2.changed);
    }

    #[test]
    fn yaml_patchers_preserve_comments_and_unrelated_keys() {
        let home = TempHome::new("yaml-patch");

        // Aider flat YAML
        let aider_path = home.path().join(".aider.conf.yml");
        let aider_orig = "# My aider config\nauto-commits: false\n";
        fs::write(&aider_path, aider_orig).unwrap();

        let aider_res = apply_agent_config_in_home(
            "aider",
            "http://127.0.0.1:3456",
            "sk-aider",
            Some("claude-sonnet-4-6"),
            false,
            home.path(),
        )
        .expect("patch aider");
        assert!(aider_res.changed);
        assert!(aider_res.backup_path.unwrap().is_file());
        let aider_new = fs::read_to_string(&aider_path).unwrap();
        assert!(aider_new.contains("# My aider config"));
        assert!(aider_new.contains("auto-commits: false"));
        assert!(aider_new.contains("openai-api-base: \"http://127.0.0.1:3456/v1\""));
        assert!(aider_new.contains("model: \"openai/claude-sonnet-4-6\""));

        // Hermes managed YAML block
        let hermes_path = home.path().join(".hermes").join("config.yaml");
        fs::create_dir_all(hermes_path.parent().unwrap()).unwrap();
        fs::write(&hermes_path, "telemetry: false\n").unwrap();
        let h1 = apply_agent_config_in_home(
            "hermes",
            "http://127.0.0.1:3456",
            "sk-hermes",
            Some("deepseek-chat"),
            false,
            home.path(),
        )
        .expect("patch hermes");
        assert!(h1.changed);
        let h_text = fs::read_to_string(&hermes_path).unwrap();
        assert!(h_text.contains("telemetry: false"));
        assert!(h_text.contains("base_url: \"http://127.0.0.1:3456/v1\""));
        let h2 = apply_agent_config_in_home(
            "hermes",
            "http://127.0.0.1:3456",
            "sk-hermes",
            Some("deepseek-chat"),
            false,
            home.path(),
        )
        .expect("idempotent hermes");
        assert!(!h2.changed);
    }

    #[test]
    fn all_auto_patchable_agents_patch_detect_and_are_idempotent() {
        let home = TempHome::new("all-auto-patch");
        let gateway = "http://127.0.0.1:3456";

        for spec in auto_patchable_agents() {
            let first = apply_agent_config_in_home(
                spec.id,
                gateway,
                "sk-ur-all-test",
                Some("claude-sonnet-4-6"),
                false,
                home.path(),
            )
            .unwrap_or_else(|e| panic!("failed patching {}: {e}", spec.id));
            assert!(first.created_new, "{} should be newly created", spec.id);
            assert!(first.changed, "{} should report changed", spec.id);
            assert!(first.target_path.is_file(), "{} file missing", spec.id);

            // Writing a config cannot install an agent.
            let detected = detect_agent_in_home(spec, home.path(), gateway, false);
            assert!(!detected.installed, "{} misdetected as installed", spec.id);
            assert!(detected.config_exists, "{} config_exists false", spec.id);
            assert!(
                detected.pointed_at_router,
                "{} not detected as pointed_at_router (content: {})",
                spec.id, first.new_content
            );

            // Second patch must be 100% idempotent
            let second = apply_agent_config_in_home(
                spec.id,
                gateway,
                "sk-ur-all-test",
                Some("claude-sonnet-4-6"),
                false,
                home.path(),
            )
            .unwrap_or_else(|e| panic!("second patch failed for {}: {e}", spec.id));
            assert!(!second.changed, "{} patch was not idempotent", spec.id);
        }
    }

    #[test]
    fn patcher_rejects_manual_agents_and_corrupt_json() {
        let home = TempHome::new("patch-errors");
        assert!(
            apply_agent_config_in_home(
                "cursor",
                "http://127.0.0.1:3456",
                "sk-x",
                None,
                false,
                home.path()
            )
            .is_err()
        );

        let bad_json_path = home.path().join(".claude").join("settings.json");
        fs::create_dir_all(bad_json_path.parent().unwrap()).unwrap();
        fs::write(&bad_json_path, "{ not valid json").unwrap();
        assert!(
            apply_agent_config_in_home(
                "claude-code",
                "http://127.0.0.1:3456",
                "sk-x",
                None,
                false,
                home.path()
            )
            .is_err()
        );
        // Must leave original corrupted file untouched
        assert_eq!(
            fs::read_to_string(&bad_json_path).unwrap(),
            "{ not valid json"
        );
    }

    // ── 4. Detection Tests ─────────────────────────────────────────────────────

    #[test]
    fn detection_reports_config_app_binary_and_router_pointing() {
        let home = TempHome::new("detect");
        let gateway = "http://127.0.0.1:3456";

        // Empty home: claude-code not installed
        let cc_spec = find_agent("claude-code").unwrap();
        let before = detect_agent_in_home(cc_spec, home.path(), gateway, false);
        assert!(!before.installed);
        assert!(!before.pointed_at_router);

        // A config file alone is neither an installation nor a router setup.
        let cc_path = home.path().join(".claude").join("settings.json");
        fs::create_dir_all(cc_path.parent().unwrap()).unwrap();
        fs::write(
            &cc_path,
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://api.anthropic.com"}}"#,
        )
        .unwrap();
        let official = detect_agent_in_home(cc_spec, home.path(), gateway, false);
        assert!(!official.installed);
        assert!(official.config_exists);
        assert!(!official.pointed_at_router);
        assert_eq!(
            official.detected_base_url.as_deref(),
            Some("https://api.anthropic.com")
        );

        // Pointed at localhost:3456 -> matches 127.0.0.1:3456 gateway
        fs::write(
            &cc_path,
            r#"{"env":{"ANTHROPIC_BASE_URL":"http://localhost:3456"}}"#,
        )
        .unwrap();
        let local_match = detect_agent_in_home(cc_spec, home.path(), gateway, false);
        assert!(local_match.pointed_at_router);
        assert!(!local_match.installed);

        // Desktop app bundle detection in ~/Applications
        let cursor_app = home.path().join("Applications").join("Cursor.app");
        fs::create_dir_all(&cursor_app).unwrap();
        let cursor = find_agent("cursor").unwrap();
        assert!(!detect_agent_in_home(cursor, home.path(), gateway, false).installed);
        #[cfg(unix)]
        {
            let executable = cursor_app.join("Contents/MacOS/Cursor");
            fs::create_dir_all(executable.parent().unwrap()).unwrap();
            write_test_executable(&executable);
            let detected = detect_agent_in_home(cursor, home.path(), gateway, false);
            assert_eq!(detected.app_path.as_deref(), Some(cursor_app.as_path()));
            assert!(detected.installed);
        }

        // Local binary detection in ~/.local/bin
        #[cfg(unix)]
        {
            let aider = find_agent("aider").unwrap();
            let aider_bin = home.path().join(".local/bin/aider");
            fs::create_dir_all(aider_bin.parent().unwrap()).unwrap();
            fs::write(&aider_bin, "#!/bin/sh\n").unwrap();
            assert!(!detect_agent_in_home(aider, home.path(), gateway, false).installed);
            write_test_executable(&aider_bin);
            let detected = detect_agent_in_home(aider, home.path(), gateway, false);
            assert_eq!(detected.binary_path.as_deref(), Some(aider_bin.as_path()));
            assert!(detected.installed);
        }

        let extension = home
            .path()
            .join(".vscode/extensions/github.copilot-chat-1.2.3");
        fs::create_dir_all(&extension).unwrap();
        let copilot = find_agent("github-copilot").unwrap();
        assert!(!detect_agent_in_home(copilot, home.path(), gateway, false).installed);
        fs::write(
            extension.join("package.json"),
            r#"{"publisher":"GitHub","name":"copilot-chat"}"#,
        )
        .unwrap();
        assert!(detect_agent_in_home(copilot, home.path(), gateway, false).installed);

        // Full system detection smoke test returns all 42 agents
        let all_det = detect_installed_agents();
        assert_eq!(all_det.len(), AGENT_COUNT);
    }

    #[cfg(unix)]
    fn write_test_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // ── 5. Presets Tests ───────────────────────────────────────────────────────

    #[test]
    fn presets_generation_weights_and_config_application() {
        let presets = builtin_presets();
        assert_eq!(presets.len(), BUILTIN_PRESET_COUNT);
        assert_eq!(presets.len(), 10);

        let expected_ids = [
            "ship-fast",
            "cost-saver",
            "quality-first",
            "offline-friendly",
            "reliability-first",
            "free-tier-max",
            "claude-hybrid-deepseek",
            "claude-hybrid-gemini",
            "codex-multi-account",
            "local-ollama-privacy",
        ];

        let mut seen = HashSet::new();
        for id in expected_ids {
            let preset = find_preset(id).unwrap_or_else(|| panic!("missing preset '{id}'"));
            assert!(seen.insert(preset.id.clone()), "duplicate preset id");
            assert!(
                preset.scenarios.default.is_some(),
                "preset '{id}' must set scenarios.default"
            );
            assert!(
                !preset.combos.is_empty(),
                "preset '{id}' must include at least one combo"
            );
            for combo in &preset.combos {
                assert!(
                    !combo.targets.is_empty(),
                    "combo '{}' has no targets",
                    combo.id
                );
            }
            assert!(preset.resilience.is_some());

            // Verify full serde round-trip with ur-core::PresetDefinition
            let json = serde_json::to_string(&preset).expect("serialize preset");
            let back: ur_core::PresetDefinition =
                serde_json::from_str(&json).expect("deserialize preset");
            assert_eq!(back, preset);
        }

        // Verify OmniRoute 6 Mode Pack weight distributions sum to ~1.0
        for mode_pack in [
            "ship-fast",
            "cost-saver",
            "quality-first",
            "offline-friendly",
            "reliability-first",
            "free-tier-max",
        ] {
            let weights = mode_pack_weights(mode_pack).expect("mode pack weights");
            assert!(
                (weights.total_weight() - 1.0).abs() < 0.01,
                "mode pack '{mode_pack}' weight sum was {}",
                weights.total_weight()
            );
        }

        // Verify applying presets to UltimateConfig (including idempotent upsert)
        let mut cfg = UltimateConfig::default();
        let applied = apply_preset_to_config(&mut cfg, "cost-saver").expect("apply cost-saver");
        assert_eq!(cfg.scenarios, applied.scenarios);
        assert_eq!(cfg.combos.len(), 1);
        assert_eq!(cfg.combos[0].strategy, ComboStrategy::CostOptimized);
        assert_eq!(cfg.resilience.token_saver_mode, TokenSaverMode::Rtk);
        assert_eq!(cfg.rules.len(), 1);

        // Applying the same preset again must upsert, not duplicate
        apply_preset_to_config(&mut cfg, "cost-saver").expect("re-apply cost-saver");
        assert_eq!(cfg.combos.len(), 1);
        assert_eq!(cfg.rules.len(), 1);

        // Privacy preset enforces local-only guardrails
        let privacy =
            apply_preset_to_config(&mut cfg, "local-ollama-privacy").expect("apply privacy");
        assert_eq!(privacy.id, "local-ollama-privacy");
        assert!(cfg.resilience.pii_redaction_enabled);
        assert!(cfg.resilience.prompt_injection_guard);
        assert!(
            cfg.scenarios
                .think
                .as_deref()
                .unwrap()
                .starts_with("ollama,")
        );

        assert!(apply_preset_to_config(&mut cfg, "no-such-preset").is_err());
    }

    // ── 6. Statusline Tests ────────────────────────────────────────────────────

    #[test]
    fn statusline_renders_plain_and_ansi_from_claude_and_router_json() {
        let claude_json = r#"{
            "session_id": "sess_42",
            "model": { "id": "claude-opus-4-6", "display_name": "Opus 4.6" },
            "workspace": { "current_dir": "/Users/dev/ultimaterouter" },
            "cost": { "total_cost_usd": 0.0425 },
            "context_window": {
                "total_input_tokens": 15234,
                "total_output_tokens": 4521,
                "context_window_size": 200000,
                "used_percentage": 42.5
            }
        }"#;

        let router_json = r#"{
            "running": true,
            "version": "1.0.0",
            "host": "127.0.0.1",
            "port": 3456,
            "active_providers": 6,
            "healthy_providers": 6,
            "active_provider": "anthropic",
            "active_model": "claude-opus-4-6",
            "active_scenario": "think",
            "last_latency_ms": 210
        }"#;

        let plain = render_statusline_from_json(
            Some(claude_json),
            Some(router_json),
            &StatuslineOptions::plain(),
        )
        .expect("render plain statusline");

        assert!(
            !plain.contains('\x1b'),
            "plain mode must not emit ANSI codes"
        );
        assert!(plain.contains("ultimaterouter"));
        assert!(plain.contains("anthropic/claude-opus-4-6"));
        assert!(plain.contains("route:think"));
        assert!(plain.contains("19.8k tok"));
        assert!(plain.contains("ctx 42%") || plain.contains("ctx 43%"));
        assert!(plain.contains("$0.043"));
        assert!(plain.contains("UR UP 6/6 210ms"));

        let ansi = render_statusline_from_json(
            Some(claude_json),
            Some(router_json),
            &StatuslineOptions::default(),
        )
        .expect("render ANSI statusline");
        assert!(ansi.contains("\x1b["));
        assert!(ansi.contains("anthropic/claude-opus-4-6"));
        assert!(ansi.contains("UR UP 6/6 210ms"));
    }

    #[test]
    fn statusline_handles_gateway_status_degraded_offline_and_string_model() {
        // Direct conversion from ur_core::GatewayStatus
        let gw = GatewayStatus {
            running: true,
            version: "1.0.0".into(),
            host: "127.0.0.1".into(),
            port: 3456,
            uptime_secs: 900,
            started_at: Utc::now(),
            active_requests: 1,
            total_requests: 55,
            active_providers: 4,
            healthy_providers: 3,
            active_profile_id: Some("claude-code".into()),
            mcp_enabled: true,
            a2a_enabled: false,
        };
        let mut snap = RouterStatusSnapshot::from(&gw);
        snap.active_scenario = Some("long_context".into());

        // Claude Code payload with string model and computed context %
        let claude = parse_claude_statusline_input(
            r#"{
                "model": "gemini-2.5-pro",
                "cwd": "/tmp/demo-repo",
                "context_window": {
                    "context_window_size": 100000,
                    "current_usage": {
                        "input_tokens": 80000,
                        "output_tokens": 1000,
                        "cache_read_input_tokens": 10000
                    }
                }
            }"#,
        )
        .expect("parse string model claude payload");

        let rendered = render_statusline(
            Some(&claude),
            Some(&snap),
            &StatuslineOptions::compact_ansi(),
        );
        assert!(rendered.contains("gemini-2.5-pro"));
        assert!(rendered.contains("[long_context]"));
        assert!(rendered.contains("90%"));
        // >=85% context triggers red ANSI color
        assert!(rendered.contains("\x1b[31m"));
        assert!(rendered.contains("UR:DEG(3/4)"));

        // Offline fallback when router is None
        let offline = render_statusline(Some(&claude), None, &StatuslineOptions::plain());
        assert!(offline.contains("UR OFFLINE"));
        assert!(offline.contains("demo-repo"));
        assert_eq!(format_token_count(1_500_000), "1.5M");
        assert_eq!(format_cost_usd(0.0025), "$0.0025");
        assert_eq!(format_cost_usd(2.5), "$2.50");
    }
}
