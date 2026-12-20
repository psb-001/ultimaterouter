//! Shared library entrypoint for the **Ultimate Router** CLI binaries (`ur` and `ultimaterouter`).
//!
//! Modules:
//! - [`commands`] — Complete `clap` CLI definition and handlers for daemon management, UI/agent
//!   launchers, 574-provider catalog/OAuth/discovery, scenarios, 22-strategy combos, routing rules
//!   & simulation, presets, CCR migration, API keys, logs, usage analytics, and Claude Code statusline.
//! - [`daemon`] — Service lease (`~/.ultimate-router/service.json`, `0600` on Unix), background
//!   daemon spawning with `/health` readiness polling, graceful shutdown, and live status probes.
//! - [`mcp_stdio`] — Full JSON-RPC 2.0 stdio MCP server (`ur mcp`) exposing all 8 Ultimate Router
//!   ToolHub tools and 4 resources.

pub mod commands;
pub mod daemon;
pub mod mcp_stdio;

use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::commands::{ChildExitCode, Cli, Commands};

/// Parse CLI arguments, initialize stderr logging, run the Tokio runtime, and execute the command.
///
/// Called directly by both the `ur` and `ultimaterouter` binary entrypoints.
pub fn run() -> Result<()> {
    let cli = Cli::parse();
    init_tracing(&cli.command);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match runtime.block_on(commands::execute(cli)) {
        Ok(()) => Ok(()),
        Err(err) => {
            if let Some(child_exit) = err.downcast_ref::<ChildExitCode>() {
                std::process::exit(child_exit.0);
            }
            Err(err)
        }
    }
}

fn init_tracing(cmd: &Commands) {
    let default_level = match cmd {
        Commands::Serve { .. }
        | Commands::Start {
            foreground: true, ..
        } => "info",
        Commands::Mcp | Commands::Statusline { .. } => "error",
        _ => "warn",
    };

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}
