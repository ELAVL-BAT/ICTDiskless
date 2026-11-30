//! Windows Defender Firewall rule management for `ICTDiskless` (§9.14).

use crate::error::WinApiError;
use std::path::Path;
use std::process::Command;

const RULE_NAME_UDP: &str = "ICTDiskless UDP (DHCP/PXE/TFTP)";
const RULE_NAME_TCP: &str = "ICTDiskless TCP (HTTP/iSCSI)";

/// Adds inbound Private+Domain firewall rules for `exe_path`:
/// - UDP 67, 69, 4011
/// - TCP 8080, 3260
pub fn add_firewall_rules(exe_path: &Path) -> Result<(), WinApiError> {
    // Remove existing rules first so repeated invocations remain idempotent.
    let _ = remove_firewall_rules();

    let exe_str = exe_path.to_str().ok_or_else(|| WinApiError::InvalidInput {
        call: "add_firewall_rules",
        message: "executable path is not valid UTF-8".into(),
    })?;

    run_netsh(&build_add_rule_args(
        RULE_NAME_UDP,
        "UDP",
        "67,69,4011",
        exe_str,
    ))?;
    run_netsh(&build_add_rule_args(
        RULE_NAME_TCP,
        "TCP",
        "8080,3260",
        exe_str,
    ))?;
    Ok(())
}

/// Removes all `ICTDiskless` inbound firewall rules. Succeeds if the rules are already absent.
pub fn remove_firewall_rules() -> Result<(), WinApiError> {
    for name in [RULE_NAME_UDP, RULE_NAME_TCP, "ICTDiskless"] {
        delete_rule_if_present(name)?;
    }
    Ok(())
}

/// Returns `true` if both `ICTDiskless` UDP and TCP firewall rules are currently configured.
#[must_use]
pub fn firewall_rules_present() -> bool {
    [RULE_NAME_UDP, RULE_NAME_TCP]
        .iter()
        .all(|name| show_rule_exists(name))
}

fn build_add_rule_args(name: &str, protocol: &str, ports: &str, exe_path: &str) -> Vec<String> {
    vec![
        "advfirewall".into(),
        "firewall".into(),
        "add".into(),
        "rule".into(),
        format!("name={name}"),
        "dir=in".into(),
        "action=allow".into(),
        format!("protocol={protocol}"),
        format!("localport={ports}"),
        "profile=private,domain".into(),
        format!("program={exe_path}"),
    ]
}

fn delete_rule_if_present(name: &str) -> Result<(), WinApiError> {
    let args = [
        "advfirewall",
        "firewall",
        "delete",
        "rule",
        &format!("name={name}"),
    ];
    let output = Command::new("netsh")
        .args(args)
        .output()
        .map_err(|e| WinApiError::Command {
            cmd: "netsh".into(),
            message: e.to_string(),
        })?;

    if output.status.success() {
        return Ok(());
    }

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if combined.to_ascii_lowercase().contains("no rules match") {
        return Ok(());
    }

    Err(WinApiError::Command {
        cmd: format!("netsh advfirewall firewall delete rule name={name}"),
        message: combined.trim().to_string(),
    })
}

fn show_rule_exists(name: &str) -> bool {
    let Ok(output) = Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "show",
            "rule",
            &format!("name={name}"),
        ])
        .output()
    else {
        return false;
    };
    output.status.success()
}

fn run_netsh(args: &[String]) -> Result<(), WinApiError> {
    let output = Command::new("netsh")
        .args(args)
        .output()
        .map_err(|e| WinApiError::Command {
            cmd: "netsh".into(),
            message: e.to_string(),
        })?;

    if output.status.success() {
        return Ok(());
    }

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Err(WinApiError::Command {
        cmd: format!("netsh {}", args.join(" ")),
        message: combined.trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_expected_netsh_arguments() {
        let args = build_add_rule_args(
            RULE_NAME_UDP,
            "UDP",
            "67,69,4011",
            r"C:\Program Files\ICTDiskless\ictd-server.exe",
        );
        assert!(args.contains(&"protocol=UDP".to_string()));
        assert!(args.contains(&"localport=67,69,4011".to_string()));
        assert!(args.contains(&"profile=private,domain".to_string()));
        assert!(args.contains(&r"program=C:\Program Files\ICTDiskless\ictd-server.exe".to_string()));
    }
}
