//! Periodic heartbeat telemetry and command polling for `ictd-agent` (§9.5, §9.13).

use crate::commands::{execute_command, parse_commands, AgentCommand};
use crate::config::{load_identity, ClientIdentity};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, UdpSocket};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

/// Interval between agent heartbeat POST requests (§9.13).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// JSON payload sent to `POST /agent/v1/heartbeat` (§9.5, §9.13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub client_id: i64,
    pub token: String,
    pub hostname: String,
    pub ip: String,
    pub uptime_s: u64,
    pub user: Option<String>,
    pub hostname_mismatch: bool,
}

/// JSON response returned by `POST /agent/v1/heartbeat`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    #[serde(default)]
    pub commands: Vec<serde_json::Value>,
}

/// Tracks OS uptime using an initial boot-time anchor plus monotonic elapsed time.
#[derive(Debug, Clone)]
pub struct UptimeTracker {
    initial_os_uptime_s: u64,
    started_at: Instant,
}

impl UptimeTracker {
    /// Creates a new tracker anchored to the current Windows OS uptime.
    #[must_use]
    pub fn new() -> Self {
        let initial_os_uptime_s = query_windows_uptime_secs().unwrap_or(0);
        Self {
            initial_os_uptime_s,
            started_at: Instant::now(),
        }
    }

    /// Creates a tracker with a known initial uptime (useful for unit tests).
    #[must_use]
    pub fn with_initial(initial_os_uptime_s: u64) -> Self {
        Self {
            initial_os_uptime_s,
            started_at: Instant::now(),
        }
    }

    /// Returns the estimated OS uptime in seconds.
    #[must_use]
    pub fn uptime_secs(&self) -> u64 {
        self.initial_os_uptime_s
            .saturating_add(self.started_at.elapsed().as_secs())
    }
}

impl Default for UptimeTracker {
    fn default() -> Self {
        Self::new()
    }
}

fn query_windows_uptime_secs() -> Option<u64> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[int64]((Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime).TotalSeconds",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .ok()
}

/// Returns the actual Windows computer name (`COMPUTERNAME` env var or `hostname` fallback).
#[must_use]
pub fn collect_hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(output) = Command::new("hostname").output() {
        if output.status.success() {
            let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    "UNKNOWN".to_string()
}

/// Checks whether the actual Windows computer name disagrees with the provisioned name.
#[must_use]
pub fn is_hostname_mismatch(actual: &str, expected: &str) -> bool {
    !actual.trim().eq_ignore_ascii_case(expected.trim())
}

/// Determines the primary outbound IPv4 address used to reach the ICTDiskless server.
#[must_use]
pub fn collect_primary_ipv4(server: &str, port: u16) -> String {
    if let Some(ip) = route_local_ipv4(server, port) {
        return ip;
    }
    if let Some(ip) = route_local_ipv4("8.8.8.8", 80) {
        return ip;
    }
    if let Ok(env_ip) = std::env::var("ICTD_AGENT_IP") {
        let trimmed = env_ip.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "127.0.0.1".to_string()
}

fn route_local_ipv4(target_host: &str, port: u16) -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect((target_host, port)).ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(v4) if !v4.ip().is_unspecified() => Some(v4.ip().to_string()),
        _ => None,
    }
}

/// Returns the currently active logged-in interactive Windows user, if any.
#[must_use]
pub fn collect_logged_in_user() -> Option<String> {
    if let Ok(output) = Command::new("query").arg("user").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(user) = parse_query_user_output(&stdout) {
                return Some(user);
            }
        }
    }

    if let Ok(user) = std::env::var("USERNAME") {
        let trimmed = user.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("SYSTEM") && !trimmed.ends_with('$')
        {
            return Some(trimmed.to_string());
        }
    }

    None
}

/// Parses `query user` output, preferring an active console/RDP session username.
#[must_use]
pub fn parse_query_user_output(output: &str) -> Option<String> {
    let mut first_user: Option<String> = None;
    for (idx, raw_line) in output.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // Skip header row (`USERNAME  SESSIONNAME  ID  STATE ...`).
        if idx == 0 && line.to_ascii_uppercase().contains("USERNAME") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(raw_name) = tokens.first() else {
            continue;
        };
        let username = raw_name.trim_start_matches('>').trim();
        if username.is_empty() {
            continue;
        }

        let is_active = tokens
            .iter()
            .any(|tok| tok.eq_ignore_ascii_case("Active") || tok.eq_ignore_ascii_case("Aktif"));
        if is_active {
            return Some(username.to_string());
        }
        if first_user.is_none() {
            first_user = Some(username.to_string());
        }
    }
    first_user
}

/// Builds a [`HeartbeatRequest`] snapshot for `identity`.
#[must_use]
pub fn build_heartbeat_request(
    identity: &ClientIdentity,
    uptime: &UptimeTracker,
) -> HeartbeatRequest {
    let hostname = collect_hostname();
    let hostname_mismatch = is_hostname_mismatch(&hostname, &identity.name);
    let ip = collect_primary_ipv4(&identity.server, identity.port);
    let user = collect_logged_in_user();

    HeartbeatRequest {
        client_id: identity.client_id,
        token: identity.token.clone(),
        hostname,
        ip,
        uptime_s: uptime.uptime_secs(),
        user,
        hostname_mismatch,
    }
}

/// Posts a heartbeat JSON request and returns parsed remote commands.
pub fn post_heartbeat(
    http: &ureq::Agent,
    url: &str,
    payload: &HeartbeatRequest,
) -> Result<Vec<AgentCommand>> {
    let body = serde_json::to_value(payload).context("failed to serialize heartbeat payload")?;
    let response = http
        .post(url)
        .send_json(body)
        .with_context(|| format!("heartbeat POST failed to {url}"))?;
    let parsed: HeartbeatResponse = response
        .into_json()
        .context("failed to parse heartbeat JSON response")?;
    Ok(parse_commands(&parsed.commands))
}

/// Runs the agent main loop until `stop_rx` is signaled or closed.
pub fn run_agent_loop(stop_rx: &mpsc::Receiver<()>) -> Result<()> {
    let identity = match load_identity() {
        Ok(Some(id)) => id,
        Ok(None) => {
            info!("No client.json found (master/edit mode); agent idling cleanly");
            let _ = stop_rx.recv();
            return Ok(());
        }
        Err(err) => {
            error!(error = %err, "Invalid client.json; agent idling until stopped");
            let _ = stop_rx.recv();
            return Ok(());
        }
    };

    let url = identity.heartbeat_url();
    let uptime = UptimeTracker::new();
    let http = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build();

    let actual_host = collect_hostname();
    if is_hostname_mismatch(&actual_host, &identity.name) {
        warn!(
            actual = %actual_host,
            expected = %identity.name,
            "hostname mismatch detected against client.json"
        );
    }

    info!(
        client_id = identity.client_id,
        name = %identity.name,
        url = %url,
        "ictd-agent started heartbeat loop"
    );

    loop {
        let payload = build_heartbeat_request(&identity, &uptime);
        match post_heartbeat(&http, &url, &payload) {
            Ok(commands) => {
                for cmd in commands {
                    if let Err(err) = execute_command(&cmd) {
                        error!(command = ?cmd, error = %err, "failed to execute agent command");
                    }
                }
            }
            Err(err) => {
                warn!(url = %url, error = %err, "heartbeat request failed; will retry");
            }
        }

        match stop_rx.recv_timeout(HEARTBEAT_INTERVAL) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                info!("ictd-agent stopping heartbeat loop");
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hostname_mismatch_case_insensitively() {
        assert!(!is_hostname_mismatch("LAB1-PC01", "LAB1-PC01"));
        assert!(!is_hostname_mismatch("lab1-pc01", "LAB1-PC01"));
        assert!(!is_hostname_mismatch("  lab1-pc01 ", "LAB1-PC01"));
        assert!(is_hostname_mismatch("DESKTOP-XYZ123", "LAB1-PC01"));
        assert!(is_hostname_mismatch("LAB1-PC02", "LAB1-PC01"));
    }

    #[test]
    fn parses_query_user_output_for_active_session() {
        let sample = "\
 USERNAME              SESSIONNAME        ID  STATE   IDLE TIME  LOGON TIME\r\n\
>student01             console             1  Active      none   27/11/2026 08:00\r\n";
        assert_eq!(
            parse_query_user_output(sample),
            Some("student01".to_string())
        );

        let multi = "\
 USERNAME              SESSIONNAME        ID  STATE   IDLE TIME  LOGON TIME\r\n\
 other                 rdp-tcp#0           2  Disc        1:02   27/11/2026 07:30\r\n\
>labadmin              console             3  Active      none   27/11/2026 08:15\r\n";
        assert_eq!(parse_query_user_output(multi), Some("labadmin".to_string()));

        assert_eq!(parse_query_user_output(""), None);
    }

    #[test]
    fn builds_and_serializes_heartbeat_request() {
        let identity = ClientIdentity {
            server: "127.0.0.1".to_string(),
            port: 8080,
            client_id: 42,
            name: "LAB1-PC42".to_string(),
            token: "secret-token".to_string(),
        };
        let uptime = UptimeTracker::with_initial(100);
        let req = build_heartbeat_request(&identity, &uptime);

        assert_eq!(req.client_id, 42);
        assert_eq!(req.token, "secret-token");
        assert!(req.uptime_s >= 100);
        assert!(!req.hostname.is_empty());
        assert!(!req.ip.is_empty());

        let json = serde_json::to_string(&req).unwrap();
        let round_trip: HeartbeatRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, req);
    }
}
