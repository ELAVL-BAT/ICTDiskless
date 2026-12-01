//! Shared UI snapshot state, formatting helpers, and CSV export.

use ictd_api::dto::{
    ClientDto, EventDto, ImageDto, InterfaceDto, JobStatusDto, SettingsResponse, StatusResponse,
};
use ictd_common::ClientStatus;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

/// Feedback banner shown at the top of the window after user commands.
#[derive(Debug, Clone)]
pub struct BannerMessage {
    pub is_error: bool,
    pub text: String,
    pub restart_required: bool,
}

/// Snapshot updated by the background polling thread and read by the egui render loop.
#[derive(Debug, Default)]
pub struct UiSnapshot {
    pub connected: bool,
    pub connection_error: Option<String>,
    pub status: Option<StatusResponse>,
    pub clients: Vec<ClientDto>,
    pub images: Vec<ImageDto>,
    pub events: Vec<EventDto>,
    pub interfaces: Vec<InterfaceDto>,
    pub settings: Option<SettingsResponse>,
    pub active_jobs: Vec<JobStatusDto>,
    pub firewall_rules_ok: Option<bool>,
    pub banner: Option<BannerMessage>,
    pub restart_required: bool,
    pub io_history_mb_s: VecDeque<(f64, f64)>,
    pub prev_io_sample: Option<(Instant, u64, u64)>,
    pub last_updated: Option<Instant>,
}

/// Returns a display string for a `JobStatusDto`'s state without importing `ictd-core`.
#[must_use]
pub fn job_state_label(job: &JobStatusDto) -> &'static str {
    match format!("{:?}", job.state).as_str() {
        "Pending" => "pending",
        "Running" => "running",
        "Done" => "done",
        "Failed" => "failed",
        _ => "unknown",
    }
}

/// Returns `true` when a background job has completed or failed.
#[must_use]
pub fn is_job_terminal(job: &JobStatusDto) -> bool {
    matches!(job_state_label(job), "done" | "failed")
}

/// Returns `true` when a job ended in failure.
#[must_use]
pub fn is_job_failed(job: &JobStatusDto) -> bool {
    job_state_label(job) == "failed"
}

/// Returns `true` for transitional booting states.
#[must_use]
pub fn is_client_booting(status: ClientStatus) -> bool {
    matches!(
        status,
        ClientStatus::Pxe
            | ClientStatus::Registering
            | ClientStatus::Provisioning
            | ClientStatus::BootingFirmware
            | ClientStatus::BootingWindows
    )
}

/// Formats byte counts cleanly as B / KB / MB / GB / TB.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats byte counts specifically in MB (e.g. for Read/Write MB columns).
#[must_use]
pub fn format_mb(bytes: u64) -> String {
    let mb = (bytes as f64) / (1024.0 * 1024.0);
    format!("{mb:.1} MB")
}

/// Formats server uptime seconds into a compact readable string.
#[must_use]
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

/// Formats the client list as RFC 4180 CSV.
#[must_use]
pub fn format_clients_csv(clients: &[ClientDto]) -> String {
    let mut out = String::from(
        "id,name,mac,status,mode,enabled,ip,image,version,firmware,logged_in_user,hostname_mismatch,writeback_bytes,bytes_read,bytes_written,last_boot_at,last_seen_at\n",
    );
    for c in clients {
        let fields = [
            c.id.to_string(),
            csv_escape(&c.name),
            csv_escape(&c.mac),
            csv_escape(&c.status.to_string()),
            c.mode.as_db_str().to_string(),
            c.enabled.to_string(),
            c.last_ip.map(|ip| ip.to_string()).unwrap_or_default(),
            csv_escape(c.image_name.as_deref().unwrap_or("")),
            c.image_version.map(|v| v.to_string()).unwrap_or_default(),
            c.firmware
                .map(|f| f.as_db_str().to_string())
                .unwrap_or_default(),
            csv_escape(c.logged_in_user.as_deref().unwrap_or("")),
            c.hostname_mismatch.to_string(),
            c.writeback_bytes.to_string(),
            c.bytes_read.to_string(),
            c.bytes_written.to_string(),
            csv_escape(c.last_boot_at.as_deref().unwrap_or("")),
            csv_escape(c.last_seen_at.as_deref().unwrap_or("")),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

fn csv_escape(val: &str) -> String {
    if val.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

/// Suggests the default path to `ictd-server.exe` next to the console executable.
#[must_use]
pub fn default_server_exe_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("ictd-server.exe");
        if sibling.exists() {
            return sibling;
        }
        return sibling;
    }
    PathBuf::from(r"C:\Program Files\ICTDiskless\ictd-server.exe")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_common::{ClientMode, FirmwareKind};
    use std::net::Ipv4Addr;

    #[test]
    fn formats_sizes_and_uptime() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_mb(10 * 1024 * 1024), "10.0 MB");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(3665), "1h 1m");
        assert_eq!(format_uptime(90061), "1d 1h 1m");
    }

    #[test]
    fn formats_clients_csv_with_escaping() {
        let clients = vec![ClientDto {
            id: 7,
            mac: "52-54-00-12-34-56".to_string(),
            name: "LAB1-PC07".to_string(),
            group_id: None,
            mode: ClientMode::Restore,
            enabled: true,
            status: ClientStatus::Online,
            image_id: Some(1),
            image_name: Some("Win11, \"Pro\"".to_string()),
            image_version: Some(2),
            firmware: Some(FirmwareKind::Uefi),
            last_ip: Some(Ipv4Addr::new(172, 30, 1, 50)),
            logged_in_user: Some("student01".to_string()),
            hostname_mismatch: false,
            bytes_read: 1_048_576,
            bytes_written: 524_288,
            writeback_bytes: 2_097_152,
            last_boot_at: Some("2026-11-27T08:00:00Z".to_string()),
            last_seen_at: Some("2026-11-27T08:05:00Z".to_string()),
            notes: None,
        }];
        let csv = format_clients_csv(&clients);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("id,name,mac,status,"));
        assert!(lines[1].contains("LAB1-PC07,52-54-00-12-34-56,Online,restore,true,172.30.1.50"));
        assert!(lines[1].contains("\"Win11, \"\"Pro\"\"\""));
    }
}
