//! Settings view: client registration policy, defaults, log level, and read-only data_dir.

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::UiSnapshot;
use egui::{RichText, Ui};
use ictd_common::{ClientMode, Config, RegistrationMode, UnknownClientAction};

/// Persistent draft fields for the Settings tab.
#[derive(Debug, Default)]
pub struct SettingsViewState {
    pub initialized: bool,
    pub registration: RegistrationMode,
    pub auto_name_pattern: String,
    pub default_mode: ClientMode,
    pub allow_rename_at_boot: bool,
    pub unknown_client_action: UnknownClientAction,
    pub log_level: String,
    pub data_dir_readonly: String,
}

impl SettingsViewState {
    pub fn load_from_config(&mut self, cfg: &Config) {
        self.initialized = true;
        self.registration = cfg.clients.registration;
        self.auto_name_pattern = cfg.clients.auto_name_pattern.clone();
        self.default_mode = cfg.clients.default_mode;
        self.allow_rename_at_boot = cfg.clients.allow_rename_at_boot;
        self.unknown_client_action = cfg.clients.unknown_client_action;
        self.log_level = cfg.server.log_level.clone();
        self.data_dir_readonly = cfg.server.data_dir.to_string_lossy().to_string();
    }
}

/// Renders the Settings view.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut SettingsViewState, bus: &CommandBus) {
    if !state.initialized {
        if let Some(settings) = &snap.settings {
            state.load_from_config(&settings.config);
        }
    }

    ui.horizontal(|ui| {
        ui.heading("Settings");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(settings) = &snap.settings {
                if ui.button("Revert Changes").clicked() {
                    state.load_from_config(&settings.config);
                }
            }
        });
    });
    ui.add_space(6.0);

    let Some(server_settings) = &snap.settings else {
        ui.label(RichText::new("Loading settings from server...").weak());
        return;
    };

    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(
            RichText::new("Client Registration & Defaults")
                .strong()
                .size(15.0),
        );
        ui.add_space(6.0);

        egui::Grid::new("settings_clients_grid")
            .num_columns(2)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                ui.label("Registration Mode:");
                egui::ComboBox::from_id_salt("settings_reg_mode")
                    .selected_text(match state.registration {
                        RegistrationMode::Prompt => "prompt (Ask PC name in iPXE)",
                        RegistrationMode::Auto => "auto (Assign via pattern)",
                        RegistrationMode::Closed => "closed (Pre-registered MACs only)",
                    })
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut state.registration,
                            RegistrationMode::Prompt,
                            "prompt (Ask PC name in iPXE)",
                        );
                        ui.selectable_value(
                            &mut state.registration,
                            RegistrationMode::Auto,
                            "auto (Assign via pattern)",
                        );
                        ui.selectable_value(
                            &mut state.registration,
                            RegistrationMode::Closed,
                            "closed (Pre-registered MACs only)",
                        );
                    });
                ui.end_row();

                ui.label("Auto-Name Pattern:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.auto_name_pattern)
                        .hint_text("PC-{n:02}")
                        .desired_width(260.0),
                );
                ui.end_row();

                ui.label("Default Client Mode:");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut state.default_mode, ClientMode::Restore, "restore");
                    ui.radio_value(
                        &mut state.default_mode,
                        ClientMode::Persistent,
                        "persistent",
                    );
                });
                ui.end_row();

                ui.label("Allow Rename at Boot:");
                ui.checkbox(
                    &mut state.allow_rename_at_boot,
                    "Allow pressing F2/key at iPXE boot to rename",
                );
                ui.end_row();

                ui.label("Closed Registration Action:");
                egui::ComboBox::from_id_salt("settings_unknown_action")
                    .selected_text(match state.unknown_client_action {
                        UnknownClientAction::Prompt => "prompt",
                        UnknownClientAction::LocalBoot => "local_boot",
                        UnknownClientAction::Poweroff => "poweroff",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut state.unknown_client_action,
                            UnknownClientAction::Prompt,
                            "prompt",
                        );
                        ui.selectable_value(
                            &mut state.unknown_client_action,
                            UnknownClientAction::LocalBoot,
                            "local_boot",
                        );
                        ui.selectable_value(
                            &mut state.unknown_client_action,
                            UnknownClientAction::Poweroff,
                            "poweroff",
                        );
                    });
                ui.end_row();
            });
    });

    ui.add_space(8.0);

    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new("Server & Storage Paths").strong().size(15.0));
        ui.add_space(6.0);

        egui::Grid::new("settings_server_grid")
            .num_columns(2)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                ui.label("Log Level:");
                egui::ComboBox::from_id_salt("settings_log_level")
                    .selected_text(&state.log_level)
                    .show_ui(ui, |ui| {
                        for lvl in ["error", "warn", "info", "debug", "trace"] {
                            ui.selectable_value(&mut state.log_level, lvl.to_string(), lvl);
                        }
                    });
                ui.end_row();

                ui.label("Data Directory (read-only):");
                ui.add_enabled(
                    false,
                    egui::TextEdit::singleline(&mut state.data_dir_readonly).desired_width(340.0),
                );
                ui.end_row();
            });
    });

    ui.add_space(10.0);

    if ui.button("Save Settings").clicked() {
        let mut updated = server_settings.config.clone();
        updated.clients.registration = state.registration;
        updated.clients.auto_name_pattern = state.auto_name_pattern.trim().to_string();
        updated.clients.default_mode = state.default_mode;
        updated.clients.allow_rename_at_boot = state.allow_rename_at_boot;
        updated.clients.unknown_client_action = state.unknown_client_action;
        updated.server.log_level = state.log_level.clone();
        bus.send(ConsoleCommand::SaveSettings(updated));
    }
}
