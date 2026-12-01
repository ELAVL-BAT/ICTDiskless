//! Network view: NIC selection, DHCP mode/pool settings, ports, and Windows Firewall rules.

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::{default_server_exe_path, UiSnapshot};
use crate::views::pill_badge;
use egui::{Color32, RichText, Ui};
use ictd_common::{Config, DhcpMode};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::str::FromStr;

/// Persistent draft state for Network settings so background polling never overwrites edits.
#[derive(Debug)]
pub struct NetworkViewState {
    pub draft: Option<Config>,
    pub pool_start_str: String,
    pub pool_end_str: String,
    pub subnet_mask_str: String,
    pub router_str: String,
    pub dns_str: String,
    pub server_exe_str: String,
    pub validation_error: Option<String>,
}

impl Default for NetworkViewState {
    fn default() -> Self {
        Self {
            draft: None,
            pool_start_str: String::new(),
            pool_end_str: String::new(),
            subnet_mask_str: String::new(),
            router_str: String::new(),
            dns_str: String::new(),
            server_exe_str: default_server_exe_path().to_string_lossy().to_string(),
            validation_error: None,
        }
    }
}

impl NetworkViewState {
    /// Initializes or resets the editable draft from the server's current `Config`.
    pub fn load_from_config(&mut self, cfg: &Config) {
        self.draft = Some(cfg.clone());
        self.pool_start_str = cfg.dhcp.pool_start.to_string();
        self.pool_end_str = cfg.dhcp.pool_end.to_string();
        self.subnet_mask_str = cfg.dhcp.subnet_mask.to_string();
        self.router_str = cfg.dhcp.router.to_string();
        self.dns_str = cfg
            .dhcp
            .dns
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        self.validation_error = None;
    }
}

/// Renders the Network view.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut NetworkViewState, bus: &CommandBus) {
    if state.draft.is_none() {
        if let Some(settings) = &snap.settings {
            state.load_from_config(&settings.config);
        }
    }

    ui.horizontal(|ui| {
        ui.heading("Network & Firewall");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(settings) = &snap.settings {
                if ui.button("Revert Changes").clicked() {
                    state.load_from_config(&settings.config);
                }
            }
        });
    });
    ui.add_space(6.0);

    if snap.restart_required {
        egui::Frame::new()
            .fill(Color32::from_rgb(135, 85, 15))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "Settings saved. Restart the ICTDiskless server service for bind IP / DHCP / port changes to take effect.",
                    )
                    .color(Color32::WHITE)
                    .strong(),
                );
            });
        ui.add_space(6.0);
    }

    let Some(mut cfg) = state.draft.clone() else {
        ui.label(RichText::new("Loading network configuration from server...").weak());
        return;
    };

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Lab NIC picker
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Lab Network Interface (bind_ip)").strong().size(15.0));
                ui.add_space(4.0);

                let selected_iface = snap
                    .interfaces
                    .iter()
                    .find(|i| i.ip == cfg.server.bind_ip);
                let combo_label = match selected_iface {
                    Some(i) => format!(
                        "{} — {}/{} ({})",
                        i.friendly_name, i.ip, i.prefix_len, i.speed_label
                    ),
                    None if cfg.server.bind_ip == Ipv4Addr::UNSPECIFIED => {
                        "0.0.0.0 (Auto-detect / Unconfigured)".to_string()
                    }
                    None => format!("{} (Custom IP)", cfg.server.bind_ip),
                };

                egui::ComboBox::from_id_salt("network_nic_combo")
                    .selected_text(combo_label)
                    .width(460.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut cfg.server.bind_ip,
                            Ipv4Addr::UNSPECIFIED,
                            "0.0.0.0 (Auto-detect)",
                        );
                        for iface in &snap.interfaces {
                            let label = format!(
                                "{} — {}/{} | {} | {}{}",
                                iface.friendly_name,
                                iface.ip,
                                iface.prefix_len,
                                iface.speed_label,
                                if iface.is_up { "UP" } else { "DOWN" },
                                if iface.dhcp_enabled { " [DHCP]" } else { " [Static]" },
                            );
                            ui.selectable_value(&mut cfg.server.bind_ip, iface.ip, label);
                        }
                    });

                if let Some(iface) = snap
                    .interfaces
                    .iter()
                    .find(|i| i.ip == cfg.server.bind_ip)
                {
                    ui.label(
                        RichText::new(format!(
                            "Adapter: {}  |  Subnet mask: {}  |  MAC: {}",
                            iface.description,
                            iface.subnet_mask,
                            iface.mac.as_deref().unwrap_or("-")
                        ))
                        .small()
                        .weak(),
                    );
                    if iface.dhcp_enabled {
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(Color32::from_rgb(150, 95, 20))
                            .corner_radius(4.0)
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(
                                        "Warning: Selected NIC has DHCP enabled. Configure a static IPv4 address in Windows so the server IP never changes while lab PCs are booted.",
                                    )
                                    .color(Color32::WHITE),
                                );
                            });
                    }
                }
            });

            ui.add_space(8.0);

            // DHCP mode & pool
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("DHCP / PXE Mode").strong().size(15.0));
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut cfg.dhcp.mode,
                        DhcpMode::Proxy,
                        "ProxyDHCP (Recommended with existing router/DHCP)",
                    );
                    ui.radio_value(
                        &mut cfg.dhcp.mode,
                        DhcpMode::Full,
                        "Full DHCP (Isolated lab switch)",
                    );
                    ui.radio_value(&mut cfg.dhcp.mode, DhcpMode::Off, "Off");
                });
                ui.label(
                    RichText::new(match cfg.dhcp.mode {
                        DhcpMode::Proxy => "ProxyDHCP listens on UDP 67 & 4011 and only supplies PXE boot options without assigning IPs.",
                        DhcpMode::Full => "Full DHCP assigns IP addresses from the pool below and serves PXE boot options.",
                        DhcpMode::Off => "DHCP/PXE responder is disabled.",
                    })
                    .small()
                    .weak(),
                );

                if cfg.dhcp.mode == DhcpMode::Full {
                    ui.add_space(6.0);
                    egui::Grid::new("dhcp_pool_grid")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Pool Start:");
                            ui.text_edit_singleline(&mut state.pool_start_str);
                            ui.end_row();

                            ui.label("Pool End:");
                            ui.text_edit_singleline(&mut state.pool_end_str);
                            ui.end_row();

                            ui.label("Subnet Mask:");
                            ui.text_edit_singleline(&mut state.subnet_mask_str);
                            ui.end_row();

                            ui.label("Default Gateway (Router):");
                            ui.text_edit_singleline(&mut state.router_str);
                            ui.end_row();

                            ui.label("DNS Servers (comma-separated):");
                            ui.text_edit_singleline(&mut state.dns_str);
                            ui.end_row();

                            ui.label("Lease Duration (seconds):");
                            ui.add(
                                egui::DragValue::new(&mut cfg.dhcp.lease_seconds)
                                    .range(60..=604_800),
                            );
                            ui.end_row();

                            ui.label("Fixed IP per Client:");
                            ui.checkbox(
                                &mut cfg.dhcp.fixed_ip_per_client,
                                "Persist IP per MAC across reboots",
                            );
                            ui.end_row();
                        });
                }
            });

            ui.add_space(8.0);

            // Ports & TFTP
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Service Ports & TFTP").strong().size(15.0));
                egui::Grid::new("ports_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("HTTP Boot Port:");
                        ui.add(
                            egui::DragValue::new(&mut cfg.server.http_boot_port)
                                .range(1..=65535),
                        );
                        ui.end_row();

                        ui.label("Admin API Port (127.0.0.1):");
                        ui.add(
                            egui::DragValue::new(&mut cfg.server.admin_api_port)
                                .range(1..=65535),
                        );
                        ui.end_row();

                        ui.label("iSCSI Target Port:");
                        ui.add(egui::DragValue::new(&mut cfg.iscsi.port).range(1..=65535));
                        ui.end_row();

                        ui.label("TFTP Server:");
                        ui.checkbox(&mut cfg.tftp.enabled, "Enabled (UDP 69)");
                        ui.end_row();

                        ui.label("TFTP Max Block Size:");
                        ui.add(
                            egui::DragValue::new(&mut cfg.tftp.max_block_size)
                                .range(512..=65464),
                        );
                        ui.end_row();

                        ui.label("TFTP Window Size:");
                        ui.add(
                            egui::DragValue::new(&mut cfg.tftp.max_window_size)
                                .range(1..=64),
                        );
                        ui.end_row();
                    });
            });

            ui.add_space(8.0);

            if let Some(err) = &state.validation_error {
                ui.label(RichText::new(err).color(Color32::from_rgb(230, 80, 70)));
                ui.add_space(4.0);
            }

            if ui.button("Save Network Settings").clicked() {
                match apply_dhcp_strings(&mut cfg, state) {
                    Ok(()) => {
                        state.validation_error = None;
                        bus.send(ConsoleCommand::SaveSettings(cfg.clone()));
                    }
                    Err(msg) => {
                        state.validation_error = Some(msg);
                    }
                }
            }

            ui.add_space(10.0);

            // Windows Firewall section
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Windows Defender Firewall").strong().size(15.0));
                    match snap.firewall_rules_ok {
                        Some(true) => pill_badge(
                            ui,
                            "RULES PRESENT",
                            Color32::from_rgb(46, 165, 86),
                            Color32::WHITE,
                        ),
                        Some(false) => pill_badge(
                            ui,
                            "RULES MISSING",
                            Color32::from_rgb(195, 70, 50),
                            Color32::WHITE,
                        ),
                        None => pill_badge(
                            ui,
                            "CHECKING...",
                            Color32::from_rgb(110, 115, 125),
                            Color32::WHITE,
                        ),
                    }
                });
                ui.label(
                    RichText::new(
                        "Inbound Private/Domain rules for ictd-server.exe: UDP 67, 69, 4011 and TCP 8080, 3260.",
                    )
                    .small()
                    .weak(),
                );
                ui.horizontal(|ui| {
                    ui.label("Server Executable:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.server_exe_str)
                            .desired_width(360.0),
                    );
                });
                let elevated = ictd_winapi::is_elevated();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(elevated, egui::Button::new("Add Firewall Rules"))
                        .on_disabled_hover_text("Requires Administrator privileges")
                        .clicked()
                    {
                        bus.send(ConsoleCommand::AddFirewallRules {
                            server_exe: PathBuf::from(state.server_exe_str.trim()),
                        });
                    }
                    if !elevated {
                        ui.label(
                            RichText::new("Run console as Administrator to modify firewall rules.")
                                .small()
                                .color(Color32::from_rgb(220, 150, 45)),
                        );
                    }
                });
            });
        });

    state.draft = Some(cfg);
}

fn apply_dhcp_strings(cfg: &mut Config, state: &NetworkViewState) -> Result<(), String> {
    if cfg.dhcp.mode != DhcpMode::Full {
        return Ok(());
    }
    cfg.dhcp.pool_start = Ipv4Addr::from_str(state.pool_start_str.trim())
        .map_err(|_| format!("Invalid pool start IP: '{}'", state.pool_start_str))?;
    cfg.dhcp.pool_end = Ipv4Addr::from_str(state.pool_end_str.trim())
        .map_err(|_| format!("Invalid pool end IP: '{}'", state.pool_end_str))?;
    cfg.dhcp.subnet_mask = Ipv4Addr::from_str(state.subnet_mask_str.trim())
        .map_err(|_| format!("Invalid subnet mask: '{}'", state.subnet_mask_str))?;
    cfg.dhcp.router = Ipv4Addr::from_str(state.router_str.trim())
        .map_err(|_| format!("Invalid router IP: '{}'", state.router_str))?;

    let mut dns_list = Vec::new();
    for part in state.dns_str.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ip = Ipv4Addr::from_str(trimmed).map_err(|_| format!("Invalid DNS IP: '{trimmed}'"))?;
        dns_list.push(ip);
    }
    cfg.dhcp.dns = dns_list;
    cfg.validate().map_err(|e| e.to_string())
}
