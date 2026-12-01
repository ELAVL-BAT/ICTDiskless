//! Clients view: filterable table, selection, lifecycle actions, modals, and CSV export.

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::{format_bytes, format_clients_csv, format_mb, is_client_booting, UiSnapshot};
use crate::views::{client_status_color, pill_badge, status_dot};
use egui::{Color32, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ictd_api::dto::{ClientDto, CreateClientRequest, UpdateClientRequest};
use ictd_common::{ClientMode, ClientStatus};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Online,
    Booting,
    Offline,
    Error,
}

impl StatusFilter {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Online => "Online",
            Self::Booting => "Booting",
            Self::Offline => "Offline",
            Self::Error => "Error",
        }
    }
}

/// Persistent UI state for the Clients tab and its modals.
#[derive(Debug)]
pub struct ClientsViewState {
    pub filter_text: String,
    pub status_filter: StatusFilter,
    pub selected_client_id: Option<i64>,
    pub show_prereg_modal: bool,
    pub prereg_mac: String,
    pub prereg_name: String,
    pub prereg_image_id: Option<i64>,
    pub prereg_mode: ClientMode,
    pub rename_modal: Option<(i64, String)>,
    pub message_modal: Option<(i64, String, String)>,
    pub csv_export_modal: Option<(PathBuf, String)>,
    pub csv_export_status: Option<String>,
    pub assign_image_id: Option<i64>,
}

impl Default for ClientsViewState {
    fn default() -> Self {
        Self {
            filter_text: String::new(),
            status_filter: StatusFilter::All,
            selected_client_id: None,
            show_prereg_modal: false,
            prereg_mac: String::new(),
            prereg_name: String::new(),
            prereg_image_id: None,
            prereg_mode: ClientMode::Restore,
            rename_modal: None,
            message_modal: None,
            csv_export_modal: None,
            csv_export_status: None,
            assign_image_id: None,
        }
    }
}

/// Renders the Clients tab.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut ClientsViewState, bus: &CommandBus) {
    // Top filter & toolbar
    ui.horizontal(|ui| {
        ui.heading("Clients");
        ui.separator();
        ui.label("Filter:");
        ui.add(
            egui::TextEdit::singleline(&mut state.filter_text)
                .hint_text("Name, MAC, IP, user...")
                .desired_width(200.0),
        );
        egui::ComboBox::from_id_salt("clients_status_filter")
            .selected_text(state.status_filter.label())
            .show_ui(ui, |ui| {
                for opt in [
                    StatusFilter::All,
                    StatusFilter::Online,
                    StatusFilter::Booting,
                    StatusFilter::Offline,
                    StatusFilter::Error,
                ] {
                    ui.selectable_value(&mut state.status_filter, opt, opt.label());
                }
            });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Export CSV").clicked() {
                let csv = format_clients_csv(&snap.clients);
                let default_path = snap
                    .settings
                    .as_ref()
                    .map(|s| s.config.server.data_dir.join("clients-export.csv"))
                    .unwrap_or_else(|| PathBuf::from("clients-export.csv"));
                state.csv_export_status = None;
                state.csv_export_modal = Some((default_path, csv));
            }
            if ui.button("+ Pre-register Client").clicked() {
                state.show_prereg_modal = true;
            }
        });
    });

    ui.add_space(6.0);

    let needle = state.filter_text.trim().to_ascii_lowercase();
    let filtered: Vec<&ClientDto> = snap
        .clients
        .iter()
        .filter(|c| matches_filter(c, &needle, state.status_filter))
        .collect();

    let selected = state
        .selected_client_id
        .and_then(|id| snap.clients.iter().find(|c| c.id == id));

    // Action bar for selected client
    render_action_bar(ui, snap, selected, state, bus);
    ui.add_space(6.0);

    // Table
    let avail_h = (ui.available_height() - 8.0).max(200.0);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_height(avail_h);
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(115.0).at_least(90.0)) // Status
            .column(Column::initial(155.0).at_least(110.0)) // Name + badges
            .column(Column::initial(130.0).at_least(110.0)) // MAC
            .column(Column::initial(105.0).at_least(90.0)) // IP
            .column(Column::initial(130.0).at_least(90.0)) // Image/Version
            .column(Column::initial(78.0).at_least(65.0)) // Mode
            .column(Column::initial(95.0).at_least(70.0)) // User
            .column(Column::initial(85.0).at_least(70.0)) // Writeback
            .column(Column::initial(135.0).at_least(100.0)) // Read/Write MB
            .column(Column::remainder().at_least(110.0)) // Last seen
            .header(24.0, |mut header| {
                for title in [
                    "Status",
                    "Name",
                    "MAC",
                    "IP",
                    "Image / Ver",
                    "Mode",
                    "User",
                    "Writeback",
                    "Read / Write",
                    "Last Seen",
                ] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(26.0, filtered.len(), |mut row| {
                    let c = filtered[row.index()];
                    let is_sel = state.selected_client_id == Some(c.id);
                    row.set_selected(is_sel);

                    row.col(|ui| {
                        status_dot(ui, client_status_color(c.status));
                        ui.label(c.status.to_string());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&c.name).strong());
                        if c.hostname_mismatch {
                            pill_badge(
                                ui,
                                "MISMATCH",
                                Color32::from_rgb(190, 60, 45),
                                Color32::WHITE,
                            );
                        }
                        if !c.enabled {
                            pill_badge(
                                ui,
                                "DISABLED",
                                Color32::from_rgb(110, 110, 120),
                                Color32::WHITE,
                            );
                        }
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&c.mac).monospace());
                    });
                    row.col(|ui| {
                        let ip = c
                            .last_ip
                            .map(|ip| ip.to_string())
                            .unwrap_or_else(|| "-".to_string());
                        ui.label(RichText::new(ip).monospace());
                    });
                    row.col(|ui| {
                        let img = match (&c.image_name, c.image_version) {
                            (Some(name), Some(ver)) => format!("{name} v{ver}"),
                            (Some(name), None) => name.clone(),
                            _ => "-".to_string(),
                        };
                        ui.label(img);
                    });
                    row.col(|ui| {
                        ui.label(c.mode.as_db_str());
                    });
                    row.col(|ui| {
                        ui.label(c.logged_in_user.as_deref().unwrap_or("-"));
                    });
                    row.col(|ui| {
                        ui.label(format_bytes(c.writeback_bytes));
                    });
                    row.col(|ui| {
                        ui.label(format!(
                            "{} / {}",
                            format_mb(c.bytes_read),
                            format_mb(c.bytes_written)
                        ));
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(c.last_seen_at.as_deref().unwrap_or("-")).small());
                    });

                    if row.response().clicked() {
                        if is_sel {
                            state.selected_client_id = None;
                        } else {
                            state.selected_client_id = Some(c.id);
                            state.assign_image_id = c.image_id;
                        }
                    }
                });
            });
    });

    // Modals
    render_prereg_modal(ui, snap, state, bus);
    render_rename_modal(ui, state, bus);
    render_message_modal(ui, state, bus);
    render_csv_modal(ui, state);
}

fn render_action_bar(
    ui: &mut Ui,
    snap: &UiSnapshot,
    selected: Option<&ClientDto>,
    state: &mut ClientsViewState,
    bus: &CommandBus,
) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        if let Some(c) = selected {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Selected: {} ({})", c.name, c.mac)).strong());
                ui.separator();

                if ui.button("Rename").clicked() {
                    state.rename_modal = Some((c.id, c.name.clone()));
                }

                let next_mode = match c.mode {
                    ClientMode::Restore => ClientMode::Persistent,
                    ClientMode::Persistent => ClientMode::Restore,
                };
                let mode_btn = match c.mode {
                    ClientMode::Restore => "Switch to Persistent",
                    ClientMode::Persistent => "Switch to Restore",
                };
                if ui.button(mode_btn).clicked() {
                    bus.send(ConsoleCommand::UpdateClient {
                        id: c.id,
                        req: UpdateClientRequest {
                            mode: Some(next_mode),
                            ..Default::default()
                        },
                        summary: format!("Set {} mode to {}", c.name, next_mode.as_db_str()),
                    });
                }

                let toggle_label = if c.enabled { "Disable" } else { "Enable" };
                if ui.button(toggle_label).clicked() {
                    bus.send(ConsoleCommand::UpdateClient {
                        id: c.id,
                        req: UpdateClientRequest {
                            enabled: Some(!c.enabled),
                            ..Default::default()
                        },
                        summary: format!(
                            "{} client {}",
                            if c.enabled { "Disabled" } else { "Enabled" },
                            c.name
                        ),
                    });
                }

                // Image assignment dropdown
                if !snap.images.is_empty() {
                    let current_img_label = state
                        .assign_image_id
                        .and_then(|id| snap.images.iter().find(|i| i.id == id))
                        .map(|i| i.display_name.as_str())
                        .unwrap_or("(Default Image)");
                    egui::ComboBox::from_id_salt("client_assign_image")
                        .selected_text(current_img_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.assign_image_id,
                                None,
                                "(Default Image)",
                            );
                            for img in &snap.images {
                                ui.selectable_value(
                                    &mut state.assign_image_id,
                                    Some(img.id),
                                    &img.display_name,
                                );
                            }
                        });
                    if state.assign_image_id != c.image_id && ui.button("Apply Image").clicked() {
                        bus.send(ConsoleCommand::UpdateClient {
                            id: c.id,
                            req: UpdateClientRequest {
                                image_id: Some(state.assign_image_id),
                                ..Default::default()
                            },
                            summary: format!("Updated assigned image for {}", c.name),
                        });
                    }
                }

                ui.separator();

                if ui.button("Reset Writeback").clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id: c.id,
                        action: "reset-writeback".to_string(),
                        text: None,
                        summary: format!("Reset writeback for {}", c.name),
                    });
                }
                if ui.button("Re-provision").clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id: c.id,
                        action: "reprovision".to_string(),
                        text: None,
                        summary: format!("Queued re-provision for {}", c.name),
                    });
                }
                if ui.button("Wake-on-LAN").clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id: c.id,
                        action: "wake".to_string(),
                        text: None,
                        summary: format!("Sent Wake-on-LAN packet to {}", c.name),
                    });
                }
                if ui.button("Reboot").clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id: c.id,
                        action: "reboot".to_string(),
                        text: None,
                        summary: format!("Queued reboot for {}", c.name),
                    });
                }
                if ui.button("Shutdown").clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id: c.id,
                        action: "shutdown".to_string(),
                        text: None,
                        summary: format!("Queued shutdown for {}", c.name),
                    });
                }
                if ui.button("Send Message").clicked() {
                    state.message_modal = Some((c.id, c.name.clone(), String::new()));
                }

                let is_offline = c.status == ClientStatus::Offline;
                let del_btn = ui.add_enabled(
                    is_offline,
                    egui::Button::new(RichText::new("Delete").color(if is_offline {
                        Color32::from_rgb(235, 95, 85)
                    } else {
                        Color32::GRAY
                    })),
                );
                if del_btn
                    .on_disabled_hover_text("Client must be Offline before deleting")
                    .clicked()
                {
                    bus.send(ConsoleCommand::DeleteClient {
                        id: c.id,
                        name: c.name.clone(),
                    });
                    state.selected_client_id = None;
                }
            });
        } else {
            ui.label(RichText::new("Click a client row to select it and run actions.").weak());
        }
    });
}

fn render_prereg_modal(
    ui: &mut Ui,
    snap: &UiSnapshot,
    state: &mut ClientsViewState,
    bus: &CommandBus,
) {
    if !state.show_prereg_modal {
        return;
    }
    let mut close = false;
    egui::Window::new("Pre-register Client")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            egui::Grid::new("prereg_grid")
                .num_columns(2)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("MAC Address:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.prereg_mac)
                            .hint_text("52-54-00-12-34-56 or 52:54:00:12:34:56"),
                    );
                    ui.end_row();

                    ui.label("PC Name:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.prereg_name).hint_text("LAB1-PC01"),
                    );
                    ui.end_row();

                    ui.label("Image:");
                    let img_label = state
                        .prereg_image_id
                        .and_then(|id| snap.images.iter().find(|i| i.id == id))
                        .map(|i| i.display_name.as_str())
                        .unwrap_or("(Server Default)");
                    egui::ComboBox::from_id_salt("prereg_image_combo")
                        .selected_text(img_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.prereg_image_id,
                                None,
                                "(Server Default)",
                            );
                            for img in &snap.images {
                                ui.selectable_value(
                                    &mut state.prereg_image_id,
                                    Some(img.id),
                                    &img.display_name,
                                );
                            }
                        });
                    ui.end_row();

                    ui.label("Mode:");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut state.prereg_mode, ClientMode::Restore, "restore");
                        ui.radio_value(
                            &mut state.prereg_mode,
                            ClientMode::Persistent,
                            "persistent",
                        );
                    });
                    ui.end_row();
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let can_submit =
                    !state.prereg_mac.trim().is_empty() && !state.prereg_name.trim().is_empty();
                if ui
                    .add_enabled(can_submit, egui::Button::new("Create"))
                    .clicked()
                {
                    bus.send(ConsoleCommand::PreRegisterClient(CreateClientRequest {
                        mac: state.prereg_mac.trim().to_string(),
                        name: state.prereg_name.trim().to_string(),
                        image_id: state.prereg_image_id,
                        mode: Some(state.prereg_mode),
                    }));
                    state.prereg_mac.clear();
                    state.prereg_name.clear();
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.show_prereg_modal = false;
    }
}

fn render_rename_modal(ui: &mut Ui, state: &mut ClientsViewState, bus: &CommandBus) {
    let Some((id, mut draft_name)) = state.rename_modal.take() else {
        return;
    };
    let mut keep_open = true;
    egui::Window::new("Rename Client")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            ui.label("Enter new Windows hostname (1-15 chars, A-Z/0-9/-):");
            ui.text_edit_singleline(&mut draft_name);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let valid = !draft_name.trim().is_empty();
                if ui.add_enabled(valid, egui::Button::new("Save")).clicked() {
                    let trimmed = draft_name.trim().to_string();
                    bus.send(ConsoleCommand::UpdateClient {
                        id,
                        req: UpdateClientRequest {
                            name: Some(trimmed.clone()),
                            ..Default::default()
                        },
                        summary: format!("Renamed client #{id} to {trimmed}"),
                    });
                    keep_open = false;
                }
                if ui.button("Cancel").clicked() {
                    keep_open = false;
                }
            });
        });
    if keep_open {
        state.rename_modal = Some((id, draft_name));
    }
}

fn render_message_modal(ui: &mut Ui, state: &mut ClientsViewState, bus: &CommandBus) {
    let Some((id, name, mut text)) = state.message_modal.take() else {
        return;
    };
    let mut keep_open = true;
    egui::Window::new(format!("Send Message to {name}"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            ui.label("Message displayed on the client's active Windows session:");
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .desired_rows(3)
                    .desired_width(340.0),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let valid = !text.trim().is_empty();
                if ui.add_enabled(valid, egui::Button::new("Send")).clicked() {
                    bus.send(ConsoleCommand::ClientAction {
                        id,
                        action: "message".to_string(),
                        text: Some(text.trim().to_string()),
                        summary: format!("Queued message to {name}"),
                    });
                    keep_open = false;
                }
                if ui.button("Cancel").clicked() {
                    keep_open = false;
                }
            });
        });
    if keep_open {
        state.message_modal = Some((id, name, text));
    }
}

fn render_csv_modal(ui: &mut Ui, state: &mut ClientsViewState) {
    let Some((path, csv)) = state.csv_export_modal.take() else {
        return;
    };
    let mut path_str = path.to_string_lossy().to_string();
    let mut keep_open = true;
    egui::Window::new("Export Clients CSV")
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            ui.label("Save path:");
            ui.add(egui::TextEdit::singleline(&mut path_str).desired_width(440.0));
            ui.horizontal(|ui| {
                if ui.button("Save to File").clicked() {
                    match std::fs::write(&path_str, &csv) {
                        Ok(()) => {
                            state.csv_export_status = Some(format!("Saved CSV to {path_str}"));
                        }
                        Err(e) => {
                            state.csv_export_status =
                                Some(format!("Failed to write {path_str}: {e}"));
                        }
                    }
                }
                if ui.button("Copy to Clipboard").clicked() {
                    ui.ctx().copy_text(csv.clone());
                    state.csv_export_status = Some("Copied CSV to clipboard.".to_string());
                }
                if ui.button("Close").clicked() {
                    keep_open = false;
                }
            });
            if let Some(status) = &state.csv_export_status {
                ui.label(status);
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut csv.clone())
                            .font(egui::TextStyle::Monospace)
                            .desired_width(450.0),
                    );
                });
        });
    if keep_open {
        state.csv_export_modal = Some((PathBuf::from(path_str), csv));
    }
}

fn matches_filter(c: &ClientDto, needle: &str, status_filter: StatusFilter) -> bool {
    let status_ok = match status_filter {
        StatusFilter::All => true,
        StatusFilter::Online => c.status == ClientStatus::Online,
        StatusFilter::Booting => is_client_booting(c.status),
        StatusFilter::Offline => c.status == ClientStatus::Offline,
        StatusFilter::Error => c.status == ClientStatus::Error,
    };
    if !status_ok {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    c.name.to_ascii_lowercase().contains(needle)
        || c.mac.to_ascii_lowercase().contains(needle)
        || c.last_ip.is_some_and(|ip| ip.to_string().contains(needle))
        || c.logged_in_user
            .as_deref()
            .is_some_and(|u| u.to_ascii_lowercase().contains(needle))
        || c.image_name
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().contains(needle))
}
