//! `ictd-server.exe` entry point.

#![forbid(unsafe_code)]

mod app;
mod cli;
mod service;

use clap::Parser;
use cli::{Cli, Command, DevCommand};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Run => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(app::run_console(cli.config_dir))
        }
        Command::Check => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(app::run_check(cli.config_dir))
        }
        Command::Service => service::run_service(cli.config_dir),
        Command::InstallService => service::install_service(cli.config_dir),
        Command::UninstallService => service::uninstall_service(),
        Command::Firewall { add, remove } => {
            if add == remove {
                anyhow::bail!("specify exactly one of --add or --remove");
            }
            if add {
                let exe = std::env::current_exe()?;
                ictd_winapi::add_firewall_rules(&exe)?;
                println!("Added ICTDiskless firewall rules for {}", exe.display());
            } else {
                ictd_winapi::remove_firewall_rules()?;
                println!("Removed ICTDiskless firewall rules.");
            }
            Ok(())
        }
        Command::Dev { sub } => match sub {
            DevCommand::MakeFixtures { dir } => app::run_dev_make_fixtures(&dir),
            DevCommand::HashDisk { path } => app::run_dev_hash_disk(&path),
        },
    }
}
