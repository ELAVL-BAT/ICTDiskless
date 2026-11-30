//! Network interface listing and default lab NIC selection.

use crate::error::NetError;
use ictd_common::Mac;
use std::net::Ipv4Addr;

/// High-level IPv4 network adapter representation for config, API, and UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterface {
    pub if_index: u32,
    pub adapter_name: String,
    pub friendly_name: String,
    pub description: String,
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub subnet_mask: Ipv4Addr,
    pub mac: Option<Mac>,
    pub link_speed_bps: u64,
    pub dhcp_enabled: bool,
    pub is_up: bool,
}

impl NetworkInterface {
    /// Human-readable link speed label (e.g. `1 Gbps`).
    #[must_use]
    pub fn speed_label(&self) -> String {
        format_speed(self.link_speed_bps)
    }

    #[must_use]
    pub fn is_apipa(&self) -> bool {
        let oct = self.ip.octets();
        oct[0] == 169 && oct[1] == 254
    }

    #[must_use]
    pub fn is_windows_ics(&self) -> bool {
        self.ip == Ipv4Addr::new(192, 168, 137, 1)
    }
}

/// Formats link speed in bps as human-readable text.
#[must_use]
pub fn format_speed(bps: u64) -> String {
    if bps == 0 || bps == u64::MAX {
        "unknown".to_string()
    } else if bps >= 1_000_000_000 {
        format!("{} Gbps", bps / 1_000_000_000)
    } else if bps >= 1_000_000 {
        format!("{} Mbps", bps / 1_000_000)
    } else {
        format!("{} Kbps", bps / 1_000)
    }
}

/// Lists all non-loopback IPv4 interfaces on this Windows host.
pub fn list_interfaces() -> Result<Vec<NetworkInterface>, NetError> {
    let raw = ictd_winapi::list_ipv4_adapters()?;
    Ok(raw
        .into_iter()
        .map(|a| NetworkInterface {
            if_index: a.if_index,
            adapter_name: a.adapter_name,
            friendly_name: a.friendly_name,
            description: a.description,
            ip: a.ip,
            prefix_len: a.prefix_len,
            subnet_mask: a.subnet_mask,
            mac: a.mac.map(Mac::from_bytes),
            link_speed_bps: a.link_speed_bps,
            dhcp_enabled: a.dhcp_enabled,
            is_up: a.is_up,
        })
        .collect())
}

/// Finds an interface matching `ip`.
#[must_use]
pub fn find_by_ip(interfaces: &[NetworkInterface], ip: Ipv4Addr) -> Option<&NetworkInterface> {
    interfaces.iter().find(|i| i.ip == ip)
}

/// Picks the best candidate lab-facing interface when `server.bind_ip` is `0.0.0.0`.
#[must_use]
pub fn pick_default_lab_adapter(interfaces: &[NetworkInterface]) -> Option<&NetworkInterface> {
    interfaces
        .iter()
        .filter(|i| i.is_up && !i.is_apipa() && !i.is_windows_ics())
        .max_by_key(|i| {
            let ethernet_bonus = if i.friendly_name.to_ascii_lowercase().contains("ethernet") {
                2u8
            } else if i.friendly_name.to_ascii_lowercase().contains("wi-fi") {
                0u8
            } else {
                1u8
            };
            let static_bonus = u8::from(!i.dhcp_enabled);
            let speed = if i.link_speed_bps == u64::MAX {
                0
            } else {
                i.link_speed_bps
            };
            (ethernet_bonus, static_bonus, speed)
        })
        .or_else(|| interfaces.iter().find(|i| i.is_up && !i.is_apipa()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_iface(name: &str, ip: Ipv4Addr, is_up: bool, dhcp: bool, speed: u64) -> NetworkInterface {
        NetworkInterface {
            if_index: 1,
            adapter_name: name.into(),
            friendly_name: name.into(),
            description: name.into(),
            ip,
            prefix_len: 24,
            subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
            mac: None,
            link_speed_bps: speed,
            dhcp_enabled: dhcp,
            is_up,
        }
    }

    #[test]
    fn picks_wired_lab_adapter_over_apipa_and_ics() {
        let list = vec![
            mk_iface(
                "Local Area Connection* 2",
                Ipv4Addr::new(192, 168, 137, 1),
                true,
                false,
                1_000_000_000,
            ),
            mk_iface("Wi-Fi", Ipv4Addr::new(169, 254, 13, 48), true, true, 0),
            mk_iface(
                "Ethernet",
                Ipv4Addr::new(172, 30, 1, 18),
                true,
                true,
                1_000_000_000,
            ),
        ];
        let picked = pick_default_lab_adapter(&list).unwrap();
        assert_eq!(picked.ip, Ipv4Addr::new(172, 30, 1, 18));
    }
}
