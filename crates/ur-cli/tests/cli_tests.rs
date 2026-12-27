//! Comprehensive CLI parsing, subcommand execution, CCR migration, statusline,
//! stdio MCP JSON-RPC 2.0, and live daemon lifecycle tests for `ur` & `ultimaterouter`.

use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser;
use serde_json::Value;
use ur_cli::commands::{
    AgentsCommand, Cli, CombosCommand, Commands, KeysCommand, ModelsCommand, PresetCommand,
    ProvidersCommand, RulesCommand,
};
use ur_cli::mcp_stdio::{MCP_PROTOCOL_VERSION, MCP_TOOL_NAMES};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    path: PathBuf,
}

impl TempHome {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ur-cli-itest-{label}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated ULTIMATE_ROUTER_HOME");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn configure_loopback_port(&self) -> u16 {
        let port = pick_ephemeral_port();
        let store = ur_storage::Storage::open(&self.path.join("ultimate-router.db"))
            .expect("open isolated test database");
        let mut config = store.load_config().expect("load test config");
        config.server.host = "127.0.0.1".into();
        config.server.port = port;
        store.save_config(&config, None).expect("save test config");
        port
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn ur_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ur")
}

fn ultimaterouter_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ultimaterouter")
}

fn run_ur(home: &TempHome, args: &[&str]) -> Output {
    Command::new(ur_bin())
        .args(args)
        .env("ULTIMATE_ROUTER_HOME", home.path())
        .output()
        .expect("execute ur binary")
}

fn run_ur_with_env(home: &TempHome, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(ur_bin());
    cmd.args(args).env("ULTIMATE_ROUTER_HOME", home.path());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("execute ur binary with extra env")
}

fn assert_ok(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success(),
        "expected command to succeed (exit {:?})\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}",
        out.status.code()
    );
    stdout
}

fn pick_ephemeral_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    assert_ne!(port, ur_core::DEFAULT_PORT);
    port
}

// ── 1. Clap Argument Parsing Across All Subcommands ────────────────────────────

#[test]
fn clap_parses_all_subcommands_and_flags() {
    // start / stop / restart / status / serve / web / ui
    let cli = Cli::try_parse_from([
        "ur",
        "start",
        "--host",
        "0.0.0.0",
        "--port",
        "4000",
        "--foreground",
    ])
    .expect("parse start");
    match cli.command {
        Commands::Start {
            host,
            port,
            foreground,
        } => {
            assert_eq!(host.as_deref(), Some("0.0.0.0"));
            assert_eq!(port, Some(4000));
            assert!(foreground);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    assert!(matches!(
        Cli::try_parse_from(["ur", "stop"]).unwrap().command,
        Commands::Stop
    ));

    let restart = Cli::try_parse_from(["ur", "restart", "--host", "127.0.0.1", "--port", "3555"])
        .expect("parse restart");
    assert!(matches!(
        restart.command,
        Commands::Restart {
            host: Some(_),
            port: Some(3555)
        }
    ));

    let status = Cli::try_parse_from(["ur", "status", "--json"]).expect("parse status");
    assert!(matches!(status.command, Commands::Status { json: true }));

    let serve = Cli::try_parse_from(["ur", "serve", "--host", "127.0.0.1", "--port", "3456"])
        .expect("parse serve");
    assert!(matches!(
        serve.command,
        Commands::Serve {
            host: Some(_),
            port: Some(3456),
            daemon_child: false
        }
    ));

    let web = Cli::try_parse_from(["ur", "web", "--port", "3457"]).expect("parse web alias");
    assert!(matches!(
        web.command,
        Commands::Serve {
            port: Some(3457),
            ..
        }
    ));

    let ui = Cli::try_parse_from(["ur", "ui", "--web", "--host", "127.0.0.1", "--port", "3456"])
        .expect("parse ui");
    assert!(matches!(
        ui.command,
        Commands::Ui {
            web: true,
            host: Some(_),
            port: Some(3456)
        }
    ));

    // code & run with trailing passthrough args
    let code = Cli::try_parse_from([
        "ur",
        "code",
        "--profile",
        "dev",
        "--model",
        "anthropic,claude-opus-4-6(high)",
        "--",
        "--resume",
        "-p",
        "fix tests",
    ])
    .expect("parse code");
    match code.command {
        Commands::Code {
            profile,
            model,
            args,
        } => {
            assert_eq!(profile.as_deref(), Some("dev"));
            assert_eq!(model.as_deref(), Some("anthropic,claude-opus-4-6(high)"));
            assert_eq!(args, vec!["--resume", "-p", "fix tests"]);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let run = Cli::try_parse_from([
        "ur",
        "run",
        "codex",
        "--profile",
        "fast",
        "--model",
        "gpt-5-codex",
        "--",
        "--full-auto",
    ])
    .expect("parse run");
    match run.command {
        Commands::Run {
            agent,
            profile,
            model,
            args,
        } => {
            assert_eq!(agent, "codex");
            assert_eq!(profile.as_deref(), Some("fast"));
            assert_eq!(model.as_deref(), Some("gpt-5-codex"));
            assert_eq!(args, vec!["--full-auto"]);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // providers subcommands
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "providers",
            "list",
            "--category",
            "free",
            "--free",
            "--configured",
            "--limit",
            "15"
        ])
        .unwrap()
        .command,
        Commands::Providers {
            command: ProvidersCommand::List {
                category: Some(_),
                free: true,
                configured: true,
                limit: 15
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "providers", "search", "anthropic", "--limit", "10"])
            .unwrap()
            .command,
        Commands::Providers {
            command: ProvidersCommand::Search { limit: 10, .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "providers", "info", "deepseek"])
            .unwrap()
            .command,
        Commands::Providers {
            command: ProvidersCommand::Info { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "providers",
            "add",
            "deepseek",
            "--api-key",
            "sk-123",
            "--label",
            "My DS",
            "--base-url",
            "https://api.deepseek.com",
            "--models",
            "deepseek-chat,deepseek-reasoner"
        ])
        .unwrap()
        .command,
        Commands::Providers {
            command: ProvidersCommand::Add {
                api_key: Some(_),
                label: Some(_),
                base_url: Some(_),
                models: Some(_),
                ..
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "providers", "remove", "deepseek"])
            .unwrap()
            .command,
        Commands::Providers {
            command: ProvidersCommand::Remove { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "providers", "test", "deepseek"])
            .unwrap()
            .command,
        Commands::Providers {
            command: ProvidersCommand::Test { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "providers", "discover", "--import", "--no-probe"])
            .unwrap()
            .command,
        Commands::Providers {
            command: ProvidersCommand::Discover {
                import: true,
                no_probe: true
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "providers",
            "oauth",
            "github-copilot",
            "--device",
            "--poll"
        ])
        .unwrap()
        .command,
        Commands::Providers {
            command: ProvidersCommand::Oauth {
                device: true,
                poll: true,
                ..
            }
        }
    ));

    // models subcommands
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "models",
            "list",
            "--provider",
            "anthropic",
            "--search",
            "claude",
            "--limit",
            "20"
        ])
        .unwrap()
        .command,
        Commands::Models {
            command: ModelsCommand::List {
                provider: Some(_),
                search: Some(_),
                limit: 20,
                ..
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "models",
            "route",
            "long-context",
            "gemini/gemini-2.5-pro"
        ])
        .unwrap()
        .command,
        Commands::Models {
            command: ModelsCommand::Route { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "models", "scenarios"])
            .unwrap()
            .command,
        Commands::Models {
            command: ModelsCommand::Scenarios
        }
    ));

    // combos subcommands
    assert!(matches!(
        Cli::try_parse_from(["ur", "combos", "list"])
            .unwrap()
            .command,
        Commands::Combos {
            command: CombosCommand::List
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "combos",
            "create",
            "panel",
            "--strategy",
            "fusion",
            "--targets",
            "anthropic/claude-opus-4-6,openai/gpt-5",
            "--judge",
            "anthropic/claude-sonnet-4-6"
        ])
        .unwrap()
        .command,
        Commands::Combos {
            command: CombosCommand::Create { judge: Some(_), .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "combos", "delete", "panel"])
            .unwrap()
            .command,
        Commands::Combos {
            command: CombosCommand::Delete { .. }
        }
    ));

    // rules subcommands
    assert!(matches!(
        Cli::try_parse_from(["ur", "rules", "list"])
            .unwrap()
            .command,
        Commands::Rules {
            command: RulesCommand::List
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "rules",
            "add",
            "claude-rule",
            "--prefix",
            "claude-",
            "--target",
            "anthropic/claude-sonnet-4-6",
            "--priority",
            "5"
        ])
        .unwrap()
        .command,
        Commands::Rules {
            command: RulesCommand::Add { priority: 5, .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "rules", "delete", "rule-1"])
            .unwrap()
            .command,
        Commands::Rules {
            command: RulesCommand::Delete { .. }
        }
    ));
    let sim = Cli::try_parse_from([
        "ur",
        "rules",
        "simulate",
        "claude-opus-4-6(high)",
        "--prompt",
        "refactor auth",
        "--tokens",
        "90000",
        "--images",
        "--tools",
        "--thinking",
    ])
    .expect("parse rules simulate");
    match sim.command {
        Commands::Rules {
            command: RulesCommand::Simulate(s),
        } => {
            assert_eq!(s.model, "claude-opus-4-6(high)");
            assert_eq!(s.prompt.as_deref(), Some("refactor auth"));
            assert_eq!(s.tokens, Some(90000));
            assert!(s.images);
            assert!(s.tools);
            assert!(s.thinking);
        }
        other => panic!("unexpected command: {other:?}"),
    }

    // agents / preset / import-ccr / keys / logs / usage / statusline / mcp
    assert!(matches!(
        Cli::try_parse_from(["ur", "agents", "list", "--installed"])
            .unwrap()
            .command,
        Commands::Agents {
            command: AgentsCommand::List {
                installed: true,
                ..
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "agents", "detect"])
            .unwrap()
            .command,
        Commands::Agents {
            command: AgentsCommand::Detect
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "agents",
            "setup",
            "claude-code",
            "--dry-run",
            "--model",
            "claude-sonnet-4-6"
        ])
        .unwrap()
        .command,
        Commands::Agents {
            command: AgentsCommand::Setup {
                dry_run: true,
                model: Some(_),
                ..
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "agents", "env", "codex"])
            .unwrap()
            .command,
        Commands::Agents {
            command: AgentsCommand::Env { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "preset", "list"])
            .unwrap()
            .command,
        Commands::Preset {
            command: PresetCommand::List
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "preset", "apply", "cost-saver"])
            .unwrap()
            .command,
        Commands::Preset {
            command: PresetCommand::Apply { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "import-ccr", "/tmp/ccr.json"])
            .unwrap()
            .command,
        Commands::ImportCcr { path: Some(_) }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "keys", "list"]).unwrap().command,
        Commands::Keys {
            command: KeysCommand::List
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur", "keys", "create", "ci", "--rpm", "60", "--budget", "12.5"
        ])
        .unwrap()
        .command,
        Commands::Keys {
            command: KeysCommand::Create {
                rpm: Some(60),
                budget: Some(_),
                ..
            }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "keys", "revoke", "abc-123"])
            .unwrap()
            .command,
        Commands::Keys {
            command: KeysCommand::Revoke { .. }
        }
    ));
    assert!(matches!(
        Cli::try_parse_from([
            "ur",
            "logs",
            "--limit",
            "15",
            "--provider",
            "openai",
            "--json"
        ])
        .unwrap()
        .command,
        Commands::Logs {
            limit: 15,
            provider: Some(_),
            json: true
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "usage", "--days", "14", "--json"])
            .unwrap()
            .command,
        Commands::Usage {
            days: 14,
            json: true
        }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "statusline", "--plain"])
            .unwrap()
            .command,
        Commands::Statusline { plain: true }
    ));
    assert!(matches!(
        Cli::try_parse_from(["ur", "mcp"]).unwrap().command,
        Commands::Mcp
    ));
}

// ── 2. Providers Search, Info, Add/Remove & Models ─────────────────────────────

#[test]
fn cli_providers_search_info_and_account_lifecycle() {
    let home = TempHome::new("providers");

    // providers search anthropic
    let search_out = assert_ok(&run_ur(&home, &["providers", "search", "anthropic"]));
    assert!(
        search_out.contains("anthropic"),
        "expected anthropic in output:\n{search_out}"
    );
    assert!(search_out.contains("Anthropic"));

    // providers info deepseek
    let info_out = assert_ok(&run_ur(&home, &["providers", "info", "deepseek"]));
    assert!(info_out.contains("deepseek"));
    assert!(info_out.contains("Base URL"));
    assert!(info_out.contains("Wire Format"));
    assert!(info_out.contains("Auth Kind"));
    assert!(info_out.contains("Models"));
    assert!(info_out.contains("deepseek-chat") || info_out.contains("deepseek-reasoner"));

    // providers add + list --configured + remove
    let add_out = assert_ok(&run_ur(
        &home,
        &[
            "providers",
            "add",
            "deepseek",
            "--api-key",
            "sk-deepseek-supersecret-9999",
            "--label",
            "DeepSeek Primary",
            "--models",
            "deepseek-chat,deepseek-reasoner",
        ],
    ));
    assert!(add_out.contains("Added provider account 'deepseek'"));
    assert!(
        !add_out.contains("sk-deepseek-supersecret-9999"),
        "API key must be redacted in terminal output"
    );

    let cfg_list = assert_ok(&run_ur(&home, &["providers", "list", "--configured"]));
    assert!(cfg_list.contains("deepseek"));
    assert!(cfg_list.contains("yes"));

    let remove_out = assert_ok(&run_ur(&home, &["providers", "remove", "deepseek"]));
    assert!(remove_out.contains("Removed provider account 'deepseek'"));
}

// ── 3. Agents List & Env, Presets List & Apply ─────────────────────────────────

#[test]
fn cli_agents_and_presets() {
    let home = TempHome::new("agents-presets");

    let agents_out = assert_ok(&run_ur(&home, &["agents", "list"]));
    assert!(agents_out.contains("42 total catalog"));
    assert!(agents_out.contains("claude-code"));
    assert!(agents_out.contains("codex"));
    assert!(agents_out.contains("opencode"));
    assert!(agents_out.contains("gemini-cli"));

    let env_out = assert_ok(&run_ur(&home, &["agents", "env", "claude-code"]));
    assert!(env_out.contains("export ANTHROPIC_BASE_URL="));
    assert!(env_out.contains("export API_TIMEOUT_MS="));

    let preset_list = assert_ok(&run_ur(&home, &["preset", "list"]));
    assert!(preset_list.contains("cost-saver"));
    assert!(preset_list.contains("quality-first"));
    assert!(preset_list.contains("ship-fast"));
    assert!(preset_list.contains("claude-hybrid-deepseek"));

    let apply_out = assert_ok(&run_ur(&home, &["preset", "apply", "cost-saver"]));
    assert!(apply_out.contains("Applied preset"));
    assert!(apply_out.contains("cost-saver"));

    let scenarios_out = assert_ok(&run_ur(&home, &["models", "scenarios"]));
    assert!(scenarios_out.contains("Active Scenario Routing Table"));
    assert!(!scenarios_out.contains("default            <not set>"));

    // Verify `ultimaterouter` alias binary works identically
    let alias_out = assert_ok(
        &Command::new(ultimaterouter_bin())
            .args(["preset", "list"])
            .env("ULTIMATE_ROUTER_HOME", home.path())
            .output()
            .expect("execute ultimaterouter binary"),
    );
    assert!(alias_out.contains("cost-saver"));
}

// ── 4. Rules Simulate (`claude-opus-4-6(high) --tokens 90000`), Combos & Keys ─

#[test]
fn cli_rules_simulate_combos_and_keys() {
    let home = TempHome::new("rules-combos-keys");

    // Configure long-context scenario first to verify 90,000 tokens triggers it,
    // and also test direct model simulation with thinking suffix `(high)`.
    let sim_text = assert_ok(&run_ur(
        &home,
        &[
            "rules",
            "simulate",
            "claude-opus-4-6(high)",
            "--tokens",
            "90000",
        ],
    ));
    assert!(sim_text.contains("Route Simulation:"));
    assert!(sim_text.contains("claude-opus-4-6(high)"));
    assert!(sim_text.contains("90000"));
    assert!(
        sim_text.to_ascii_lowercase().contains("high"),
        "expected thinking level 'high' in simulation output:\n{sim_text}"
    );

    let sim_json_str = assert_ok(&run_ur(
        &home,
        &[
            "rules",
            "simulate",
            "claude-opus-4-6(high)",
            "--tokens",
            "90000",
            "--json",
        ],
    ));
    let sim_json: Value = serde_json::from_str(&sim_json_str).expect("valid simulation JSON");
    assert_eq!(sim_json["thinking"]["level"], "high");
    assert_eq!(sim_json["trace"]["estimated_input_tokens"], 90000);
    assert_eq!(sim_json["candidates"][0]["model"], "claude-opus-4-6");

    // Add a model-prefix rule & confirm it takes effect in simulation
    let rule_add = assert_ok(&run_ur(
        &home,
        &[
            "rules",
            "add",
            "opus-to-openrouter",
            "--prefix",
            "claude-opus",
            "--target",
            "openrouter/anthropic/claude-opus-4-6",
            "--priority",
            "5",
        ],
    ));
    assert!(rule_add.contains("Added routing rule 'opus-to-openrouter'"));

    let sim_after_rule = assert_ok(&run_ur(
        &home,
        &["rules", "simulate", "claude-opus-4-6(high)", "--json"],
    ));
    let sim_rule_json: Value = serde_json::from_str(&sim_after_rule).expect("valid JSON");
    assert_eq!(sim_rule_json["matched_rule"], "opus-to-openrouter");
    assert_eq!(sim_rule_json["candidates"][0]["provider_id"], "openrouter");

    // Combos CRUD
    let combo_create = assert_ok(&run_ur(
        &home,
        &[
            "combos",
            "create",
            "coding-panel",
            "--strategy",
            "fusion",
            "--targets",
            "anthropic/claude-opus-4-6,openai/gpt-5",
            "--judge",
            "anthropic/claude-sonnet-4-6",
        ],
    ));
    assert!(combo_create.contains("Saved combo 'coding-panel'"));

    let combo_list = assert_ok(&run_ur(&home, &["combos", "list"]));
    assert!(combo_list.contains("coding-panel"));
    assert!(combo_list.contains("fusion"));

    assert_ok(&run_ur(&home, &["combos", "delete", "coding-panel"]));

    // Keys create, list, revoke
    let key_create = assert_ok(&run_ur(
        &home,
        &[
            "keys", "create", "ci-bot", "--rpm", "120", "--budget", "25.0",
        ],
    ));
    assert!(key_create.contains("ur-sk-"));
    let key_id = key_create
        .lines()
        .find_map(|line| line.strip_prefix("  ID     : "))
        .expect("extract key id")
        .trim()
        .to_string();

    let key_list = assert_ok(&run_ur(&home, &["keys", "list"]));
    assert!(key_list.contains("ci-bot"));
    assert!(key_list.contains("active"));

    let key_revoke = assert_ok(&run_ur(&home, &["keys", "revoke", &key_id]));
    assert!(key_revoke.contains("Revoked API key 'ci-bot'"));

    let key_list_after = assert_ok(&run_ur(&home, &["keys", "list"]));
    assert!(key_list_after.contains("revoked"));
}

// ── 5. CCR Import with ${ENV} Interpolation ────────────────────────────────────

#[test]
fn cli_import_ccr_interpolates_env_and_persists_to_sqlite() {
    let home = TempHome::new("import-ccr");
    let ccr_path = home.path().join("legacy-ccr-config.json");
    let ccr_json = r#"{
  "HOST": "127.0.0.1",
  "PORT": 3456,
  "API_TIMEOUT_MS": 300000,
  "Providers": [
    {
      "name": "deepseek",
      "api_base_url": "https://api.deepseek.com/chat/completions",
      "api_key": "${TEST_CCR_DEEPSEEK_KEY}",
      "models": ["deepseek-chat", "deepseek-reasoner"]
    },
    {
      "name": "openrouter",
      "api_base_url": "https://openrouter.ai/api/v1/chat/completions",
      "api_key": "${TEST_CCR_OR_KEY:-sk-fallback-default}",
      "models": ["anthropic/claude-sonnet-4"]
    }
  ],
  "Router": {
    "default": "deepseek,deepseek-chat",
    "think": "deepseek,deepseek-reasoner",
    "longContext": "openrouter,anthropic/claude-sonnet-4",
    "longContextThreshold": 75000
  }
}"#;
    fs::write(&ccr_path, ccr_json).expect("write temp CCR config");

    let import_out = assert_ok(&run_ur_with_env(
        &home,
        &["import-ccr", ccr_path.to_str().unwrap()],
        &[("TEST_CCR_DEEPSEEK_KEY", "sk-ds-interpolated-42")],
    ));
    assert!(import_out.contains("Imported CCR configuration"));
    assert!(import_out.contains("Providers imported : 2"));
    assert!(import_out.contains("deepseek,deepseek-chat"));
    assert!(import_out.contains("deepseek,deepseek-reasoner"));
    assert!(import_out.contains("threshold 75000"));

    // Confirm persistence by reading SQLite directly through ur-storage
    let store = ur_storage::Storage::open(&home.path().join("ultimate-router.db"))
        .expect("open imported db");
    let cfg = store.load_config().expect("load imported config");
    assert_eq!(cfg.providers.len(), 2);
    let ds = cfg
        .providers
        .iter()
        .find(|p| p.id == "deepseek")
        .expect("deepseek account");
    assert_eq!(ds.api_key.as_deref(), Some("sk-ds-interpolated-42"));
    let or = cfg
        .providers
        .iter()
        .find(|p| p.id == "openrouter")
        .expect("openrouter account");
    assert_eq!(or.api_key.as_deref(), Some("sk-fallback-default"));
    assert_eq!(
        cfg.scenarios.default.as_deref(),
        Some("deepseek,deepseek-chat")
    );
    assert_eq!(cfg.scenarios.long_context_threshold, 75_000);
}

// ── 6. Statusline (`ur statusline --plain`) ────────────────────────────────────

#[test]
fn cli_statusline_plain_renders_claude_code_stdin_json() {
    let home = TempHome::new("statusline");
    home.configure_loopback_port();
    let claude_payload = r#"{
        "session_id": "sess_99",
        "model": { "id": "claude-opus-4-6", "display_name": "Opus 4.6" },
        "workspace": { "current_dir": "/Users/dev/ultimaterouter" },
        "cost": { "total_cost_usd": 0.0425 },
        "context_window": {
            "total_input_tokens": 12000,
            "total_output_tokens": 3500,
            "context_window_size": 200000,
            "used_percentage": 35.0
        }
    }"#;

    let mut child = Command::new(ur_bin())
        .args(["statusline", "--plain"])
        .env("ULTIMATE_ROUTER_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ur statusline");

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(claude_payload.as_bytes())
        .expect("write stdin json");
    let out = child.wait_with_output().expect("wait statusline");
    let stdout = assert_ok(&out);
    let line = stdout.trim();

    assert!(!line.is_empty(), "statusline should emit a non-empty line");
    assert!(
        !line.contains('\x1b'),
        "plain mode must contain no ANSI escapes: {line}"
    );
    assert!(
        line.contains("ultimaterouter"),
        "expected workspace dir in: {line}"
    );
    assert!(
        line.contains("claude-opus-4-6"),
        "expected model in: {line}"
    );
    assert!(
        line.contains("$0.043") || line.contains("$0.042"),
        "expected cost in: {line}"
    );
    assert!(line.contains("UR"), "expected UR router badge in: {line}");
}

// ── 7. Stdio MCP Server (`ur mcp`) End-to-End JSON-RPC 2.0 ────────────────────

#[test]
fn cli_mcp_stdio_initialize_tools_list_and_tools_call() {
    let home = TempHome::new("mcp-stdio");
    home.configure_loopback_port();

    let rpc_requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"cli-test","version":"1.0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ur_status","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ur_search_providers","arguments":{"query":"deepseek","limit":5}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"ur_list_models","arguments":{"provider_id":"anthropic","limit":10}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"ur_simulate_route","arguments":{"model":"claude-opus-4-6(high)","token_count":90000}}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"ur_search_context_archive","arguments":{"query":"authentication","limit":5}}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"ur_list_agents","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"ur_usage_summary","arguments":{"days":7}}}"#,
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"ur_health_check","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":12,"method":"resources/list"}"#,
    ]
    .join("\n")
        + "\n";

    let mut child = Command::new(ur_bin())
        .arg("mcp")
        .env("ULTIMATE_ROUTER_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ur mcp");

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(rpc_requests.as_bytes())
        .expect("write JSON-RPC requests");
    drop(child.stdin.take());

    let out = child.wait_with_output().expect("wait ur mcp");
    let stdout = assert_ok(&out);

    let replies: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("invalid JSON line '{l}': {e}")))
        .collect();

    // 13 lines sent, 1 notification -> 12 JSON-RPC responses
    assert_eq!(replies.len(), 12, "expected 12 responses, got:\n{stdout}");

    // 1. initialize
    assert_eq!(replies[0]["jsonrpc"], "2.0");
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(
        replies[0]["result"]["protocolVersion"],
        MCP_PROTOCOL_VERSION
    );
    assert_eq!(
        replies[0]["result"]["serverInfo"]["name"],
        "ultimate-router"
    );

    // 2. ping
    assert_eq!(replies[1]["id"], 2);
    assert!(replies[1]["result"].is_object());

    // 3. tools/list -> all 8 tools
    assert_eq!(replies[2]["id"], 3);
    let tools = replies[2]["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 8);
    for expected in MCP_TOOL_NAMES {
        assert!(
            tools.iter().any(|t| t["name"] == *expected),
            "missing tool '{expected}'"
        );
    }

    // 4. ur_status
    assert_eq!(replies[3]["id"], 4);
    assert_eq!(replies[3]["result"]["isError"], false);
    assert!(
        replies[3]["result"]["structuredContent"]["total_providers_catalog"]
            .as_u64()
            .unwrap_or(0)
            >= 574
    );

    // 5. ur_search_providers
    assert_eq!(replies[4]["id"], 5);
    assert_eq!(replies[4]["result"]["isError"], false);
    let providers = replies[4]["result"]["structuredContent"]["providers"]
        .as_array()
        .expect("providers array");
    assert!(providers.iter().any(|p| p["id"] == "deepseek"));

    // 6. ur_list_models
    assert_eq!(replies[5]["id"], 6);
    assert_eq!(replies[5]["result"]["isError"], false);
    assert!(
        replies[5]["result"]["structuredContent"]["returned"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // 7. ur_simulate_route
    assert_eq!(replies[6]["id"], 7);
    assert_eq!(replies[6]["result"]["isError"], false);
    assert_eq!(
        replies[6]["result"]["structuredContent"]["thinking"]["level"],
        "high"
    );
    assert_eq!(
        replies[6]["result"]["structuredContent"]["estimated_tokens"],
        90000
    );

    // 8. ur_search_context_archive
    assert_eq!(replies[7]["id"], 8);
    assert_eq!(replies[7]["result"]["isError"], false);
    assert_eq!(replies[7]["result"]["structuredContent"]["total"], 0);

    // 9. ur_list_agents
    assert_eq!(replies[8]["id"], 9);
    assert_eq!(replies[8]["result"]["isError"], false);
    assert_eq!(replies[8]["result"]["structuredContent"]["total"], 42);

    // 10. ur_usage_summary
    assert_eq!(replies[9]["id"], 10);
    assert_eq!(replies[9]["result"]["isError"], false);
    assert_eq!(
        replies[9]["result"]["structuredContent"]["total_requests"],
        0
    );

    // 11. ur_health_check
    assert_eq!(replies[10]["id"], 11);
    assert_eq!(replies[10]["result"]["isError"], false);
    assert!(replies[10]["result"]["structuredContent"]["accounts"].is_array());

    // 12. resources/list
    assert_eq!(replies[11]["id"], 12);
    assert!(
        replies[11]["result"]["resources"]
            .as_array()
            .expect("resources")
            .len()
            >= 4
    );
}

// ── 8. Discover, OAuth PKCE, Models List/Route, Logs & Usage ───────────────────

#[test]
fn cli_discover_oauth_models_logs_and_usage() {
    let home = TempHome::new("misc-commands");

    // providers discover --no-probe --import with injected env var
    let disc_out = assert_ok(&run_ur_with_env(
        &home,
        &["providers", "discover", "--no-probe", "--import"],
        &[("DEEPSEEK_API_KEY", "sk-discovered-deepseek-8888")],
    ));
    assert!(disc_out.contains("deepseek"));
    assert!(disc_out.contains("Imported"));
    assert!(
        !disc_out.contains("sk-discovered-deepseek-8888"),
        "discovered API key must be masked in stdout"
    );

    // providers oauth claude (PKCE S256 URL)
    let oauth_out = assert_ok(&run_ur(&home, &["providers", "oauth", "claude"]));
    assert!(oauth_out.contains("OAuth 2.0 PKCE"));
    assert!(oauth_out.contains("code_challenge_method=S256"));
    assert!(oauth_out.contains("https://"));

    // models list & route
    let models_out = assert_ok(&run_ur(
        &home,
        &["models", "list", "--provider", "anthropic", "--limit", "10"],
    ));
    assert!(models_out.contains("anthropic"));

    let route_out = assert_ok(&run_ur(
        &home,
        &["models", "route", "long-context", "gemini/gemini-2.5-pro"],
    ));
    assert!(route_out.contains("Updated scenario 'long-context' -> gemini/gemini-2.5-pro"));

    let sim_lc = assert_ok(&run_ur(
        &home,
        &[
            "rules",
            "simulate",
            "claude-opus-4-6(high)",
            "--tokens",
            "90000",
            "--json",
        ],
    ));
    let sim_lc_json: Value = serde_json::from_str(&sim_lc).expect("valid JSON");
    assert_eq!(sim_lc_json["scenario"], "longContext");
    assert_eq!(sim_lc_json["candidates"][0]["provider_id"], "gemini");
    assert_eq!(sim_lc_json["candidates"][0]["model"], "gemini-2.5-pro");

    // logs --json & usage --json
    let logs_json: Value =
        serde_json::from_str(&assert_ok(&run_ur(&home, &["logs", "--json"]))).expect("logs json");
    assert!(logs_json.is_array());

    let usage_json: Value = serde_json::from_str(&assert_ok(&run_ur(
        &home,
        &["usage", "--days", "7", "--json"],
    )))
    .expect("usage json");
    assert_eq!(usage_json["total_requests"], 0);
}

// ── 9. Live Background Daemon Lifecycle (`start`, `status --json`, `stop`) ────

struct StopDaemonOnDrop<'a>(&'a TempHome);

impl Drop for StopDaemonOnDrop<'_> {
    fn drop(&mut self) {
        if self.0.path().join("service.json").is_file() {
            let _ = Command::new(ur_bin())
                .arg("stop")
                .env("ULTIMATE_ROUTER_HOME", self.0.path())
                .output();
        }
    }
}

#[test]
fn cli_daemon_start_status_and_stop_lifecycle() {
    let home = TempHome::new("daemon-lifecycle");
    // `status` probes the persisted endpoint after `stop` removes the lease.
    let port = home.configure_loopback_port();
    let _cleanup = StopDaemonOnDrop(&home);
    let port_str = port.to_string();

    // A detached child can inherit pipe handles on Windows. Capture the launcher
    // in files so reading its output never waits for the daemon to stop.
    let stdout = home.path().join("start.stdout");
    let stderr = home.path().join("start.stderr");
    let mut launcher = Command::new(ur_bin())
        .args(["start", "--host", "127.0.0.1", "--port", &port_str])
        .env("ULTIMATE_ROUTER_HOME", home.path())
        .stdin(std::process::Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = launcher.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = launcher.kill();
            let _ = launcher.wait();
            panic!("daemon launcher timed out after 30 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let start_out = assert_ok(&Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    });
    assert!(start_out.contains("Ultimate Router daemon started"));
    assert!(start_out.contains(&format!("http://127.0.0.1:{port}")));

    // Verify service.json exists with 0600 permissions
    let lease_path = home.path().join("service.json");
    assert!(
        lease_path.is_file(),
        "service.json must exist while running"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&lease_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "service.json must be 0600");
    }

    // Query live status --json
    let status_out = assert_ok(&run_ur(&home, &["status", "--json"]));
    let status_json: Value = serde_json::from_str(&status_out).expect("valid status json");
    assert_eq!(status_json["running"], true);
    assert_eq!(status_json["port"], port);
    assert!(status_json["pid"].as_u64().unwrap_or(0) > 0);
    assert!(status_json["catalog_providers"].as_u64().unwrap_or(0) >= 574);

    // Stop daemon cleanly
    let stop_out = assert_ok(&run_ur(&home, &["stop"]));
    assert!(stop_out.contains("Stopped Ultimate Router daemon"));
    assert!(
        !lease_path.exists(),
        "service.json must be cleaned up on stop"
    );

    // Status now reports stopped
    let stopped_out = assert_ok(&run_ur(&home, &["status", "--json"]));
    let stopped_json: Value = serde_json::from_str(&stopped_out).expect("valid stopped json");
    assert_eq!(stopped_json["running"], false);
    assert_eq!(stopped_json["port"], port);
}
