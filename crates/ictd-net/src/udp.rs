//! UDP socket creation with broadcast and port-conflict diagnostic helpers.

use crate::error::NetError;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use tokio::net::UdpSocket;

/// Returns a helpful troubleshooting hint when binding `port` fails.
#[must_use]
pub fn port_conflict_hint(port: u16, err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::AddrInUse
        || err.kind() == std::io::ErrorKind::PermissionDenied
    {
        match port {
            67 => " (port 67 is in use or blocked: check Windows Internet Connection Sharing 'SharedAccess', Windows DHCP Server role, or another PXE tool; ensure an elevated prompt)".to_string(),
            69 => " (port 69 is in use or blocked: check if another TFTP server or WDS is running; ensure an elevated prompt)".to_string(),
            4011 => " (port 4011 is in use: check if WDS or another ProxyDHCP server is running)".to_string(),
            8080 => " (port 8080 is in use: change server.http_boot_port or stop the conflicting process)".to_string(),
            3260 => " (port 3260 is in use: check Microsoft iSCSI Target Server or another iSCSI target)".to_string(),
            _ => String::new(),
        }
    } else {
        String::new()
    }
}

/// Binds a unicast non-blocking Tokio `UdpSocket` to `ip:port`.
pub fn bind_udp_unicast(ip: Ipv4Addr, port: u16) -> Result<UdpSocket, NetError> {
    let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.set_nonblocking(true)
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.bind(&addr.into()).map_err(|source| NetError::Bind {
        addr,
        hint: port_conflict_hint(port, &source),
        source,
    })?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).map_err(|source| NetError::SocketConfig { addr, source })
}

/// Binds a broadcast-capable UDP socket for DHCP / ProxyDHCP on `ip:port`.
///
/// Binding to the specific lab interface IP avoids conflicts with Windows ICS (`SharedAccess`)
/// when ICS is bound to `192.168.137.1:67` on another adapter.
pub fn bind_dhcp_socket(ip: Ipv4Addr, port: u16) -> Result<UdpSocket, NetError> {
    let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.set_reuse_address(true)
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.set_broadcast(true)
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.set_nonblocking(true)
        .map_err(|source| NetError::SocketConfig { addr, source })?;
    sock.bind(&addr.into()).map_err(|source| NetError::Bind {
        addr,
        hint: port_conflict_hint(port, &source),
        source,
    })?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).map_err(|source| NetError::SocketConfig { addr, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_broadcast_udp_socket_on_loopback() {
        let sock = bind_dhcp_socket(Ipv4Addr::LOCALHOST, 0).expect("bind loopback");
        let local = sock.local_addr().unwrap();
        assert_eq!(local.ip(), Ipv4Addr::LOCALHOST);
        assert!(sock.broadcast().unwrap());
    }
}
