//! Dashboard view: service health lights, client counters, I/O totals, and recent 20 events.

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::{format_mb, format_uptime, is_client_booting, UiSnapshot};
use crate::views::{pill_badge, service_health_parts, status_dot};
use egui::{Color32, RichText, Ui};
use ictd_common::{ClientStatus, ServiceHealth};

/// Renders the Dashboard view.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, bus: &CommandBus, open_wizard: &mut bool) {
    ui.horizontal(|ui| {
        ui.heading("Dashboard");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Refresh").clicked() {
                bus.send(ConsoleCommand::RefreshNow);
            }
            if ui.button("Setup Wizard").clicked() {
                *open_wizard = true;
            }
        });
    });
    ui.add_space(6.0);

    // Server overview & service status lights
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Services").strong().size(15.0));
            if let Some(status) = &snap.status {
                ui.separator();
                ui.label(format!(
                    "v{}  |  Bind IP: {}  |  Uptime: {}  |  Live iSCSI sessions: {}",
                    status.version,
                    status.bind_ip,
                    format_uptime(status.uptime_secs),
                    status.live_iscsi_sessions
                ));
            }
        });
        ui.add_space(6.0);

        if let Some(status) = &snap.status {
            let services: [(&str, &ServiceHealth); 5] = [
                ("DHCP / ProxyDHCP", &status.services.dhcp),
                ("TFTP", &status.services.tftp),
                ("HTTP Boot", &status.services.http_boot),
                ("iSCSI Target", &status.services.iscsi),
                ("Admin API", &status.services.admin_api),
            ];
            ui.columns(5, |cols| {
                for (idx, (name, health)) in services.iter().enumerate() {
                    let (color, label, detail) = service_health_parts(health);
                    let card_bg = cols[idx].visuals().extreme_bg_color;
                    egui::Frame::new()
                        .fill(card_bg)
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::same(8))
                        .show(&mut cols[idx], |ui| {
                            ui.set_min_height(64.0);
                            ui.horizontal(|ui| {
                                status_dot(ui, color);
                                ui.label(RichText::new(*name).strong());
                            });
                            ui.label(RichText::new(label).color(color).strong());
                            ui.label(RichText::new(detail).small().weak());
                        });
                }
            });
        } else {
            ui.label(RichText::new("Waiting for server status...").weak());
        }
    });

    ui.add_space(8.0);

    // Client counters & Read/Write MB totals
    let total = snap.clients.len();
    let online = snap
        .clients
        .iter()
        .filter(|c| c.status == ClientStatus::Online)
        .count();
    let booting = snap
        .clients
        .iter()
        .filter(|c| is_client_booting(c.status))
        .count();
    let offline = snap
        .clients
        .iter()
        .filter(|c| matches!(c.status, ClientStatus::Offline | ClientStatus::Error))
        .count();

    let total_read_bytes: u64 = snap.clients.iter().map(|c| c.bytes_read).sum();
    let total_write_bytes: u64 = snap.clients.iter().map(|c| c.bytes_written).sum();
    let (latest_read_mbs, latest_write_mbs) =
        snap.io_history_mb_s.back().copied().unwrap_or((0.0, 0.0));

    ui.columns(5, |cols| {
        metric_card(
            &mut cols[0],
            "Online",
            &online.to_string(),
            Color32::from_rgb(46, 184, 92),
        );
        metric_card(
            &mut cols[1],
            "Booting",
            &booting.to_string(),
            Color32::from_rgb(245, 166, 35),
        );
        metric_card(
            &mut cols[2],
            "Offline",
            &offline.to_string(),
            Color32::from_rgb(130, 138, 150),
        );
        metric_card(
            &mut cols[3],
            "Total Clients",
            &total.to_string(),
            Color32::from_rgb(90, 155, 235),
        );
        egui::Frame::group(cols[4].style()).show(&mut cols[4], |ui| {
            ui.set_min_height(66.0);
            ui.label(RichText::new("Total Disk I/O").small().weak());
            ui.label(
                RichText::new(format!(
                    "R: {} ({latest_read_mbs:.1} MB/s)",
                    format_mb(total_read_bytes)
                ))
                .strong(),
            );
            ui.label(
                RichText::new(format!(
                    "W: {} ({latest_write_mbs:.1} MB/s)",
                    format_mb(total_write_bytes)
                ))
                .strong(),
            );
        });
    });

    ui.add_space(8.0);

    // Recent 20 events
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new("Recent Events (last 20)").strong().size(15.0));
        ui.add_space(4.0);
        if snap.events.is_empty() {
            ui.label(RichText::new("No events recorded yet.").weak());
        } else {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("dashboard_recent_events")
                        .striped(true)
                        .num_columns(4)
                        .spacing([12.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Time").strong());
                            ui.label(RichText::new("Level").strong());
                            ui.label(RichText::new("Kind").strong());
                            ui.label(RichText::new("Message").strong());
                            ui.end_row();

                            for ev in snap.events.iter().take(20) {
                                ui.label(RichText::new(&ev.ts).monospace().small());
                                let (fill, fg) = match ev.level.as_str() {
                                    "error" => (Color32::from_rgb(175, 45, 45), Color32::WHITE),
                                    "warn" => (Color32::from_rgb(190, 125, 25), Color32::WHITE),
                                    _ => (Color32::from_rgb(55, 110, 175), Color32::WHITE),
                                };
                                pill_badge(ui, &ev.level, fill, fg);
                                ui.label(RichText::new(&ev.kind).monospace().small());
                                ui.label(&ev.message);
                                ui.end_row();
                            }
                        });
                });
        }
    });
}

fn metric_card(ui: &mut Ui, title: &str, value: &str, accent: Color32) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_height(66.0);
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(title).small().weak());
        ui.label(RichText::new(value).size(24.0).strong().color(accent));
    });
}
