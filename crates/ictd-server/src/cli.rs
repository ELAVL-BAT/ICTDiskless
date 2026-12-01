//! CLI argument definitions for `ictd-server.exe` (§9.14, §14.2).

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "ictd-server",
    version,
    about = "ICTDiskless PXE + iSCSI boot server"
)]
pub struct Cli {
    /// Override configuration directory (default: C:\ProgramData\ICTDiskless or ICTD_CONFIG_DIR)
    #[arg(long, global = true, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the server in foreground console mode (Ctrl+C to stop)
    Run,
    /// Run self-diagnostics (adapters, port availability, data directory)
    Check,
    /// Windows Service Control Manager entry point (invoked by Windows SCM)
    Service,
    /// Register the ICTDiskless Windows Service
    InstallService,
    /// Unregister the ICTDiskless Windows Service
    UninstallService,
    /// Manage Windows Firewall inbound rules for ICTDiskless
    Firewall {
        #[arg(long)]
        add: bool,
        #[arg(long)]
        remove: bool,
    },
    /// Developer storage utilities (fixtures & disk hashing)
    Dev {
        #[command(subcommand)]
        sub: DevCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum DevCommand {
    /// Generate small dynamic + differencing VHDX test fixtures in `<dir>`
    MakeFixtures { dir: PathBuf },
    /// Compute full virtual disk SHA-256 via `VhdxChain`
    HashDisk { path: PathBuf },
}
