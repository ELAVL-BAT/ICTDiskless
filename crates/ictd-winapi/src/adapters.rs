//! IPv4 network adapter enumeration via `GetAdaptersAddresses`.

use crate::error::WinApiError;
use std::net::Ipv4Addr;
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_INCLUDE_PREFIX, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

const IP_ADAPTER_DHCP_ENABLED: u32 = 0x0004;

/// Information about a single IPv4 address bound to a local Windows network adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    pub if_index: u32,
    pub adapter_name: String,
    pub friendly_name: String,
    pub description: String,
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub subnet_mask: Ipv4Addr,
    pub mac: Option<[u8; 6]>,
    pub link_speed_bps: u64,
    pub dhcp_enabled: bool,
    pub is_up: bool,
}

/// Enumerates non-loopback IPv4 adapters on the local host.
pub fn list_ipv4_adapters() -> Result<Vec<AdapterInfo>, WinApiError> {
    let flags = GAA_FLAG_INCLUDE_PREFIX;
    let mut buf_len: u32 = 16 * 1024;
    let mut buffer: Vec<u8> = vec![0u8; buf_len as usize];

    for _ in 0..4 {
        let ptr = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `ptr` points to a valid mutable buffer of `buf_len` bytes.
        let rc =
            unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(ptr), &mut buf_len) };
        if rc == ERROR_SUCCESS.0 {
            return Ok(parse_adapters(ptr));
        }
        if rc == ERROR_BUFFER_OVERFLOW.0 {
            buffer.resize(buf_len as usize, 0);
            continue;
        }
        return Err(WinApiError::Win32 {
            call: "GetAdaptersAddresses",
            code: rc,
            message: std::io::Error::from_raw_os_error(rc as i32).to_string(),
        });
    }

    Err(WinApiError::Win32 {
        call: "GetAdaptersAddresses",
        code: ERROR_BUFFER_OVERFLOW.0,
        message: "buffer overflow after retries".into(),
    })
}

fn parse_adapters(head: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<AdapterInfo> {
    let mut out = Vec::new();
    let mut cur = head;

    while !cur.is_null() {
        // SAFETY: `cur` comes from the linked list returned by `GetAdaptersAddresses`.
        let adapter = unsafe { &*cur };
        // SAFETY: union access for IPv4 interface index.
        let if_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
        // SAFETY: union access for adapter flags.
        let flags = unsafe { adapter.Anonymous2.Flags };

        let adapter_name = if adapter.AdapterName.is_null() {
            String::new()
        } else {
            // SAFETY: null-terminated ANSI string provided by Win32.
            unsafe { adapter.AdapterName.to_string() }.unwrap_or_default()
        };
        let friendly_name = if adapter.FriendlyName.is_null() {
            String::new()
        } else {
            // SAFETY: null-terminated UTF-16 string provided by Win32.
            unsafe { adapter.FriendlyName.to_string() }.unwrap_or_default()
        };
        let description = if adapter.Description.is_null() {
            String::new()
        } else {
            // SAFETY: null-terminated UTF-16 string provided by Win32.
            unsafe { adapter.Description.to_string() }.unwrap_or_default()
        };

        let mac = if adapter.PhysicalAddressLength == 6 {
            let mut m = [0u8; 6];
            m.copy_from_slice(&adapter.PhysicalAddress[..6]);
            Some(m)
        } else {
            None
        };

        let is_up = adapter.OperStatus == IfOperStatusUp;
        let dhcp_enabled = (flags & IP_ADAPTER_DHCP_ENABLED) != 0;
        let link_speed_bps = adapter.TransmitLinkSpeed;

        let mut ua_ptr = adapter.FirstUnicastAddress;
        while !ua_ptr.is_null() {
            // SAFETY: `ua_ptr` is part of the adapter's unicast linked list.
            let ua = unsafe { &*ua_ptr };
            if !ua.Address.lpSockaddr.is_null()
                && (ua.Address.iSockaddrLength as usize) >= std::mem::size_of::<SOCKADDR_IN>()
            {
                // SAFETY: `lpSockaddr` points to a valid sockaddr of length >= SOCKADDR_IN.
                let sa = unsafe { &*(ua.Address.lpSockaddr.cast::<SOCKADDR_IN>()) };
                if sa.sin_family == AF_INET {
                    // SAFETY: reading s_addr union field of IN_ADDR.
                    let raw_ip = unsafe { sa.sin_addr.S_un.S_addr };
                    let ip = Ipv4Addr::from(u32::from_be(raw_ip));
                    if !ip.is_loopback() {
                        let prefix_len = ua.OnLinkPrefixLength.min(32);
                        let subnet_mask = prefix_to_mask(prefix_len);
                        out.push(AdapterInfo {
                            if_index,
                            adapter_name: adapter_name.clone(),
                            friendly_name: friendly_name.clone(),
                            description: description.clone(),
                            ip,
                            prefix_len,
                            subnet_mask,
                            mac,
                            link_speed_bps,
                            dhcp_enabled,
                            is_up,
                        });
                    }
                }
            }
            ua_ptr = ua.Next;
        }

        cur = adapter.Next;
    }

    out
}

fn prefix_to_mask(prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::from(u32::MAX << (32 - u32::from(prefix_len)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_host_adapters() {
        let adapters = list_ipv4_adapters().expect("GetAdaptersAddresses should succeed");
        // Verify prefix_to_mask sanity as well
        assert_eq!(prefix_to_mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(prefix_to_mask(16), Ipv4Addr::new(255, 255, 0, 0));
        for a in &adapters {
            assert!(!a.ip.is_loopback());
        }
    }
}
