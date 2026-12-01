//! Admin Console views and shared UI widgets.

pub mod clients;
pub mod dashboard;
pub mod images;
pub mod logs;
pub mod network;
pub mod settings;
pub mod wizard;

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::{is_job_failed, is_job_terminal, job_state_label};
use egui::{Color32, RichText, Ui};
use ictd_api::dto::JobStatusDto;
use ictd_common::{ClientStatus, ServiceHealth};

/// Draws a small colored pill badge.
pub fn pill_badge(ui: &mut Ui, label: &str, fill: Color32, text_color: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(11.0).strong().color(text_color));
        });
}

/// Draws a colored circle indicator dot.
pub fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

#[must_use]
pub fn client_status_color(status: ClientStatus) -> Color32 {
    match status {
        ClientStatus::Online => Color32::from_rgb(46, 184, 92),
        ClientStatus::Pxe
        | ClientStatus::Registering
        | ClientStatus::Provisioning
        | ClientStatus::BootingFirmware
        | ClientStatus::BootingWindows => Color32::from_rgb(245, 166, 35),
        ClientStatus::Error => Color32::from_rgb(220, 68, 55),
        ClientStatus::Offline => Color32::from_rgb(130, 138, 150),
    }
}

#[must_use]
pub fn service_health_parts(health: &ServiceHealth) -> (Color32, &'static str, String) {
    match health {
        ServiceHealth::Running { bind } => (
            Color32::from_rgb(46, 184, 92),
            "Running",
            format!("Listening on {bind}"),
        ),
        ServiceHealth::Disabled => (
            Color32::from_rgb(130, 138, 150),
            "Disabled",
            "Disabled in configuration".to_string(),
        ),
        ServiceHealth::Stopped => (
            Color32::from_rgb(210, 150, 40),
            "Stopped",
            "Not running".to_string(),
        ),
        ServiceHealth::Error { message, hint } => {
            let detail = match hint {
                Some(h) if !h.trim().is_empty() => format!("{message}\nHint: {h}"),
                _ => message.clone(),
            };
            (Color32::from_rgb(220, 68, 55), "Error", detail)
        }
    }
}

/// Renders active and recently finished background jobs with progress bars.
pub fn render_jobs_strip(ui: &mut Ui, jobs: &[JobStatusDto], bus: &CommandBus) {
    if jobs.is_empty() {
        return;
    }
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new("Background Jobs").strong());
        for job in jobs {
            ui.horizontal(|ui| {
                let state_str = job_state_label(job);
                let (fill, fg) = if is_job_failed(job) {
                    (Color32::from_rgb(160, 40, 40), Color32::WHITE)
                } else if is_job_terminal(job) {
                    (Color32::from_rgb(38, 130, 72), Color32::WHITE)
                } else {
                    (Color32::from_rgb(45, 105, 190), Color32::WHITE)
                };
                pill_badge(ui, &format!("{} ({})", job.kind, state_str), fill, fg);
                let frac = (job.percent as f32 / 100.0).clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(frac)
                        .desired_width(220.0)
                        .show_percentage(),
                );
                ui.label(&job.message);
                if is_job_terminal(job) && ui.small_button("Dismiss").clicked() {
                    bus.send(ConsoleCommand::DismissJob(job.id.clone()));
                }
            });
        }
    });
    ui.add_space(6.0);
}
