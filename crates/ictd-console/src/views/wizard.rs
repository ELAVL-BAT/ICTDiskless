//! First-run setup wizard modal and banner (NIC selection -> DHCP mode -> first image import).

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::UiSnapshot;
use crate::views::render_jobs_strip;
use egui::{Color32, RichText, Ui};
use ictd_api::dto::{CreateEmptyImageRequest, ImportImageRequest};
use ictd_common::{DhcpMode, FirmwareKind};
use std::net::Ipv4Addr;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WizardStep {
    #[default]
    Nic,
    Dhcp,
    Image,
}

#[derive(Debug)]
pub struct WizardState {
    pub open: bool,
    pub auto_prompted: bool,
    pub dismissed_banner: bool,
    pub step: WizardStep,

    pub selected_ip: Ipv4Addr,
    pub dhcp_mode: DhcpMode,
    pub pool_start: String,
    pub pool_end: String,
    pub subnet_mask: String,
    pub router: String,
    pub network_error: Option<String>,
    pub initialized_from_server: bool,

    pub use_empty_image: bool,
    pub import_path: String,
    pub display_name: String,
    pub slug: String,
    pub move_file: bool,
    pub skip_validation: bool,
    pub empty_firmware: FirmwareKind,
}

impl Default for WizardState {
    fn default() -> Self {
        Self {
            open: false,
            auto_prompted: false,
            dismissed_banner: false,
            step: WizardStep::Nic,
            selected_ip: Ipv4Addr::UNSPECIFIED,
            dhcp_mode: DhcpMode::Proxy,
            pool_start: "192.168.100.100".to_string(),
            pool_end: "192.168.100.250".to_string(),
            subnet_mask: "255.255.255.0".to_string(),
            router: "192.168.100.1".to_string(),
            network_error: None,
            initialized_from_server: false,
            use_empty_image: false,
            import_path: String::new(),
            display_name: "Windows 11 Lab".to_string(),
            slug: "win11-lab".to_string(),
            move_file: false,
            skip_validation: false,
            empty_firmware: FirmwareKind::Uefi,
        }
    }
}

/// Returns `true` when initial setup appears incomplete (`bind_ip == 0.0.0.0` or no images).
#[must_use]
pub fn is_setup_incomplete(snap: &UiSnapshot) -> bool {
    if !snap.connected {
        return false;
    }
    let bind_unset = snap
        .settings
        .as_ref()
        .is_some_and(|s| s.config.server.bind_ip == Ipv4Addr::UNSPECIFIED);
    let no_images = snap.images.is_empty();
    bind_unset || no_images
}

/// Renders the optional first-run banner and wizard modal.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut WizardState, bus: &CommandBus) {
    if !state.initialized_from_server {
        if let Some(settings) = &snap.settings {
            let cfg = &settings.config;
            state.selected_ip = if cfg.server.bind_ip != Ipv4Addr::UNSPECIFIED {
                cfg.server.bind_ip
            } else {
                snap.interfaces
                    .iter()
                    .find(|i| i.is_up)
                    .map_or(Ipv4Addr::UNSPECIFIED, |i| i.ip)
            };
            state.dhcp_mode = cfg.dhcp.mode;
            state.pool_start = cfg.dhcp.pool_start.to_string();
            state.pool_end = cfg.dhcp.pool_end.to_string();
            state.subnet_mask = cfg.dhcp.subnet_mask.to_string();
            state.router = cfg.dhcp.router.to_string();
            state.initialized_from_server = true;
        }
    }

    let incomplete = is_setup_incomplete(snap);
    if incomplete && !state.auto_prompted {
        state.open = true;
        state.auto_prompted = true;
    }

    if incomplete && !state.dismissed_banner && !state.open {
        egui::Frame::new()
            .fill(Color32::from_rgb(35, 75, 130))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(
                            "First-Run Setup: Configure your lab NIC, DHCP mode, and first master image.",
                        )
                        .color(Color32::WHITE)
                        .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            state.dismissed_banner = true;
                        }
                        if ui.button("Launch Setup Wizard").clicked() {
                            state.open = true;
                        }
                    });
                });
            });
        ui.add_space(6.0);
    }

    if !state.open {
        return;
    }

    let mut keep_open = true;
    egui::Window::new("ICTDiskless First-Run Setup Wizard")
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            // Step indicator
            ui.horizontal(|ui| {
                step_tab(ui, &mut state.step, WizardStep::Nic, "1. Lab NIC");
                ui.label("→");
                step_tab(ui, &mut state.step, WizardStep::Dhcp, "2. DHCP Mode");
                ui.label("→");
                step_tab(ui, &mut state.step, WizardStep::Image, "3. First Image");
            });
            ui.separator();

            match state.step {
                WizardStep::Nic => render_step_nic(ui, snap, state),
                WizardStep::Dhcp => render_step_dhcp(ui, snap, state, bus),
                WizardStep::Image => render_step_image(ui, snap, state, bus),
            }

            ui.separator();
            ui.horizontal(|ui| {
                if state.step != WizardStep::Nic && ui.button("← Back").clicked() {
                    state.step = match state.step {
                        WizardStep::Nic => WizardStep::Nic,
                        WizardStep::Dhcp => WizardStep::Nic,
                        WizardStep::Image => WizardStep::Dhcp,
                    };
                }
                if state.step != WizardStep::Image && ui.button("Next →").clicked() {
                    state.step = match state.step {
                        WizardStep::Nic => WizardStep::Dhcp,
                        WizardStep::Dhcp => WizardStep::Image,
                        WizardStep::Image => WizardStep::Image,
                    };
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close Wizard").clicked() {
                        keep_open = false;
                    }
                });
            });
        });

    if !keep_open {
        state.open = false;
    }
}

fn step_tab(ui: &mut Ui, current: &mut WizardStep, target: WizardStep, label: &str) {
    let active = *current == target;
    let text = if active {
        RichText::new(label)
            .strong()
            .color(Color32::from_rgb(100, 175, 255))
    } else {
        RichText::new(label)
    };
    if ui.selectable_label(active, text).clicked() {
        *current = target;
    }
}

fn render_step_nic(ui: &mut Ui, snap: &UiSnapshot, state: &mut WizardState) {
    ui.label(RichText::new("Step 1: Select the Lab-Facing Network Adapter").strong());
    ui.label("Choose the Ethernet adapter connected to your lab switch. A static IPv4 address is strongly recommended.");
    ui.add_space(6.0);

    let selected_label = snap
        .interfaces
        .iter()
        .find(|i| i.ip == state.selected_ip)
        .map(|i| {
            format!(
                "{} — {}/{} ({})",
                i.friendly_name, i.ip, i.prefix_len, i.speed_label
            )
        })
        .unwrap_or_else(|| state.selected_ip.to_string());

    egui::ComboBox::from_id_salt("wizard_nic_combo")
        .selected_text(selected_label)
        .width(480.0)
        .show_ui(ui, |ui| {
            for iface in &snap.interfaces {
                let lbl = format!(
                    "{} — {}/{} | {} {}",
                    iface.friendly_name,
                    iface.ip,
                    iface.prefix_len,
                    iface.speed_label,
                    if iface.dhcp_enabled {
                        "[DHCP]"
                    } else {
                        "[Static]"
                    }
                );
                ui.selectable_value(&mut state.selected_ip, iface.ip, lbl);
            }
        });

    if snap
        .interfaces
        .iter()
        .any(|i| i.ip == state.selected_ip && i.dhcp_enabled)
    {
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Warning: This NIC uses DHCP. Assign a static IP in Windows so lab PCs do not lose their iSCSI server.",
            )
            .color(Color32::from_rgb(230, 155, 45)),
        );
    }
}

fn render_step_dhcp(ui: &mut Ui, snap: &UiSnapshot, state: &mut WizardState, bus: &CommandBus) {
    ui.label(RichText::new("Step 2: Choose DHCP / PXE Mode").strong());
    ui.add_space(4.0);

    ui.radio_value(
        &mut state.dhcp_mode,
        DhcpMode::Proxy,
        "ProxyDHCP (Recommended when an existing router/DHCP server gives IPs)",
    );
    ui.radio_value(
        &mut state.dhcp_mode,
        DhcpMode::Full,
        "Full DHCP (Isolated lab switch with no other DHCP server)",
    );
    ui.radio_value(&mut state.dhcp_mode, DhcpMode::Off, "Off");

    if state.dhcp_mode == DhcpMode::Full {
        ui.add_space(6.0);
        egui::Grid::new("wizard_dhcp_grid")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label("Pool Start:");
                ui.text_edit_singleline(&mut state.pool_start);
                ui.end_row();
                ui.label("Pool End:");
                ui.text_edit_singleline(&mut state.pool_end);
                ui.end_row();
                ui.label("Subnet Mask:");
                ui.text_edit_singleline(&mut state.subnet_mask);
                ui.end_row();
                ui.label("Gateway:");
                ui.text_edit_singleline(&mut state.router);
                ui.end_row();
            });
    }

    if let Some(err) = &state.network_error {
        ui.label(RichText::new(err).color(Color32::from_rgb(230, 80, 70)));
    }

    ui.add_space(6.0);
    if ui.button("Save NIC & DHCP Settings").clicked() {
        if let Some(settings) = &snap.settings {
            let mut cfg = settings.config.clone();
            cfg.server.bind_ip = state.selected_ip;
            cfg.dhcp.mode = state.dhcp_mode;
            if cfg.dhcp.mode == DhcpMode::Full {
                let parsed = (|| -> Result<(), String> {
                    cfg.dhcp.pool_start = Ipv4Addr::from_str(state.pool_start.trim())
                        .map_err(|_| "Invalid pool start IP".to_string())?;
                    cfg.dhcp.pool_end = Ipv4Addr::from_str(state.pool_end.trim())
                        .map_err(|_| "Invalid pool end IP".to_string())?;
                    cfg.dhcp.subnet_mask = Ipv4Addr::from_str(state.subnet_mask.trim())
                        .map_err(|_| "Invalid subnet mask".to_string())?;
                    cfg.dhcp.router = Ipv4Addr::from_str(state.router.trim())
                        .map_err(|_| "Invalid gateway IP".to_string())?;
                    cfg.validate().map_err(|e| e.to_string())
                })();
                if let Err(msg) = parsed {
                    state.network_error = Some(msg);
                    return;
                }
            }
            state.network_error = None;
            bus.send(ConsoleCommand::SaveSettings(cfg));
        }
    }
}

fn render_step_image(ui: &mut Ui, snap: &UiSnapshot, state: &mut WizardState, bus: &CommandBus) {
    ui.label(RichText::new("Step 3: Add Your First Master Image").strong());
    ui.horizontal(|ui| {
        ui.radio_value(&mut state.use_empty_image, false, "Import Existing VHDX");
        ui.radio_value(
            &mut state.use_empty_image,
            true,
            "Create Empty Image (Install Windows over iSCSI)",
        );
    });
    ui.add_space(6.0);

    egui::Grid::new("wizard_image_grid")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            if !state.use_empty_image {
                ui.label("Source VHDX Path:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.import_path)
                        .hint_text(r"D:\Captures\win11-master.vhdx")
                        .desired_width(320.0),
                );
                ui.end_row();
            }
            ui.label("Display Name:");
            ui.text_edit_singleline(&mut state.display_name);
            ui.end_row();

            ui.label("Slug:");
            ui.text_edit_singleline(&mut state.slug);
            ui.end_row();

            if state.use_empty_image {
                ui.label("Firmware:");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut state.empty_firmware, FirmwareKind::Uefi, "UEFI");
                    ui.radio_value(&mut state.empty_firmware, FirmwareKind::Bios, "BIOS");
                });
                ui.end_row();
            }
        });

    if !state.use_empty_image {
        ui.checkbox(&mut state.move_file, "Move file instead of copying");
        ui.checkbox(
            &mut state.skip_validation,
            "Skip Windows iSCSI readiness validation",
        );
        let ready = !state.import_path.trim().is_empty()
            && !state.display_name.trim().is_empty()
            && !state.slug.trim().is_empty();
        if ui
            .add_enabled(ready, egui::Button::new("Import VHDX"))
            .clicked()
        {
            bus.send(ConsoleCommand::ImportImage(ImportImageRequest {
                path: state.import_path.trim().to_string(),
                display_name: state.display_name.trim().to_string(),
                slug: state.slug.trim().to_string(),
                move_file: state.move_file,
                skip_validation: state.skip_validation,
            }));
        }
    } else {
        let ready = !state.display_name.trim().is_empty() && !state.slug.trim().is_empty();
        if ui
            .add_enabled(ready, egui::Button::new("Create Empty Image"))
            .clicked()
        {
            bus.send(ConsoleCommand::CreateEmptyImage(CreateEmptyImageRequest {
                slug: state.slug.trim().to_string(),
                display_name: state.display_name.trim().to_string(),
                firmware: state.empty_firmware,
            }));
        }
    }

    ui.add_space(6.0);
    render_jobs_strip(ui, &snap.active_jobs, bus);
}
