//! ICTDiskless Admin Console GUI (§9.12).

#![forbid(unsafe_code)]

mod api_client;
mod app;
mod commands;
mod startup;
mod state;
mod views;

use crate::app::IctdConsoleApp;
use crate::startup::{
    effective_config_dir, load_connection_config, parse_args, usage_text, ConnectionConfig,
    LoadConfigError,
};
use egui::{Color32, RichText};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let args = parse_args(std::env::args().skip(1))?;
    if args.show_help {
        print!("{}", usage_text());
        return Ok(());
    }

    let config_dir = effective_config_dir(args.config_dir.as_deref());
    match load_connection_config(&config_dir) {
        Ok(conn) => run_console_window(conn),
        Err(LoadConfigError::PermissionDenied { path, message }) => {
            if !ictd_winapi::is_elevated() {
                match ictd_winapi::relaunch_elevated() {
                    Ok(()) => return Ok(()),
                    Err(uac_err) => {
                        let msg = format!(
                            "Administrator privileges are required to read {}.\n\nUAC elevation did not complete: {uac_err}",
                            path.display()
                        );
                        return run_startup_error_window(config_dir, msg, true);
                    }
                }
            }
            let msg = format!(
                "Permission denied reading {} even though the process is elevated: {message}",
                path.display()
            );
            run_startup_error_window(config_dir, msg, false)
        }
        Err(err) => run_startup_error_window(config_dir, err.to_string(), false),
    }
}

fn run_console_window(conn: ConnectionConfig) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ICTDiskless Admin Console",
        options,
        Box::new(move |cc| Ok(Box::new(IctdConsoleApp::new(cc, conn)))),
    )
    .map_err(|e| anyhow::anyhow!("failed to launch GUI window: {e}"))
}

fn run_startup_error_window(
    config_dir: PathBuf,
    error_message: String,
    can_elevate: bool,
) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([540.0, 260.0])
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "ICTDiskless Admin Console — Startup Error",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(StartupErrorApp {
                config_dir,
                error_message,
                can_elevate,
                active_app: None,
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("failed to launch error dialog: {e}"))
}

struct StartupErrorApp {
    config_dir: PathBuf,
    error_message: String,
    can_elevate: bool,
    active_app: Option<IctdConsoleApp>,
}

impl eframe::App for StartupErrorApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(app) = &mut self.active_app {
            app.update(ctx, frame);
            return;
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(
                RichText::new("Unable to Start ICTDiskless Admin Console")
                    .color(Color32::from_rgb(230, 85, 75)),
            );
            ui.add_space(8.0);
            ui.label(format!("Config directory: {}", self.config_dir.display()));
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(&self.error_message);
            });
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                if self.can_elevate
                    && !ictd_winapi::is_elevated()
                    && ui.button("Relaunch as Administrator").clicked()
                {
                    match ictd_winapi::relaunch_elevated() {
                        Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => {
                            self.error_message = format!("UAC elevation failed: {e}");
                        }
                    }
                }
                if ui.button("Close").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }
}
