//! ICTDiskless Client Agent (`ictd-agent.exe`, §9.13).

#![forbid(unsafe_code)]

pub mod commands;
pub mod config;
pub mod heartbeat;
pub mod service;

use clap::{Parser, Subcommand};
use std::sync::mpsc;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "ictd-agent",
    version,
    about = "ICTDiskless client telemetry and remote management agent"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the agent in foreground console mode
    Run,
    /// Windows Service Control Manager entry point (invoked by SCM)
    Service,
    /// Install the ICTDisklessAgent Windows Service
    InstallService,
    /// Uninstall the ICTDisklessAgent Windows Service
    UninstallService,
}

fn init_console_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::Run) {
        Command::Run => {
            init_console_logging();
            let (_stop_tx, stop_rx) = mpsc::channel();
            heartbeat::run_agent_loop(&stop_rx)
        }
        Command::Service => service::run_service(),
        Command::InstallService => {
            init_console_logging();
            service::install_service()
        }
        Command::UninstallService => {
            init_console_logging();
            service::uninstall_service()
        }
    }
}
